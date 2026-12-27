//! Bounded background operations. Snapshots contain public device state only.
//! Never read Wi-Fi keys or persist network or Bluetooth identifiers.
use super::{
    Page, backlight,
    input::{self, Guard},
    wlan,
};
use muelle_shell::audio_devices;
use std::{sync::mpsc, time::Duration};
use windows::{
    Devices::{
        Enumeration::{DeviceInformation, DeviceInformationKind, DevicePairingResultStatus},
        Radios::{Radio, RadioAccessStatus, RadioKind, RadioState},
    },
    Foundation::TypedEventHandler,
    Win32::{
        Devices::Display::*,
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
    },
    core::{HSTRING, Result as WinResult},
};
use windows_collections::IIterable;
use windows_future::IAsyncOperation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Location,
    Unavailable,
    Changed,
    Rejected,
    Timeout,
    Unsupported,
    Permission,
    NotSaved,
}
pub(super) type Outcome<T> = Result<T, Fault>;
#[derive(Clone, Debug)]
pub(super) struct Peer {
    pub container: String,
    pub name: String,
    pub connected: Option<bool>,
    pub battery: Option<u8>,
    pub id: String,
}
#[derive(Default)]
pub(super) struct Snapshot {
    pub guard: Guard,
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub networks: Vec<wlan::Network>,
    pub peers: Vec<Peer>,
    pub outputs: Vec<audio_devices::Device>,
    pub brightness: Option<Level>,
}
pub(super) enum Job {
    Read,
    Scan,
    Network(wlan::Network, Option<super::password::Password>, bool),
    Output(String),
    Pair(String),
    Radio(bool, bool, IAsyncOperation<RadioAccessStatus>),
    Brightness(Level, u8),
}
impl Job {
    pub fn writes(&self) -> bool {
        !matches!(self, Self::Read | Self::Scan)
    }
}
fn kind(wifi: bool) -> RadioKind {
    if wifi {
        RadioKind::WiFi
    } else {
        RadioKind::Bluetooth
    }
}

// Use one OS snapshot for the two radio controls. Never choose a random
// adapter if the user has more than one of a kind.
fn radios() -> WinResult<Vec<Radio>> {
    Ok(Radio::GetRadiosAsync()?.join()?.into_iter().collect())
}
fn single(list: &[Radio], wifi: bool) -> Option<&Radio> {
    let mut matching = list.iter().filter(|r| r.Kind() == Ok(kind(wifi)));
    let first = matching.next();
    if matching.next().is_none() {
        first
    } else {
        None
    }
}
fn is_on(list: &[Radio], wifi: bool) -> Option<bool> {
    match single(list, wifi)?.State().ok()? {
        RadioState::On => Some(true),
        RadioState::Off => Some(false),
        _ => None,
    }
}
fn set_radio(wifi: bool, enabled: bool, access: IAsyncOperation<RadioAccessStatus>) -> Outcome<()> {
    if !matches!(access.join(), Ok(RadioAccessStatus::Allowed)) {
        return Err(Fault::Permission);
    }
    let list = radios().map_err(|_| Fault::Unavailable)?;
    let radio = single(&list, wifi).ok_or(Fault::Unsupported)?;
    let desired = if enabled {
        RadioState::On
    } else {
        RadioState::Off
    };
    if radio.State() == Ok(desired) {
        return Ok(());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let token = radio
        .StateChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send(());
            Ok(())
        }))
        .map_err(|_| Fault::Unavailable)?;
    // Repeat the interlock at the last possible point after consent. The
    // physical keyboard or mouse might have been unplugged with the UI open.
    if !wifi && !enabled && input::check() != Guard::Safe {
        let _ = radio.RemoveStateChanged(token);
        return Err(Fault::Changed);
    }
    let status = radio.SetStateAsync(desired).and_then(|op| op.join());
    if status == Ok(RadioAccessStatus::Allowed) && radio.State() != Ok(desired) {
        let _ = rx.recv_timeout(Duration::from_secs(4));
    }
    let _ = radio.RemoveStateChanged(token);
    if status != Ok(RadioAccessStatus::Allowed) {
        return Err(Fault::Permission);
    }
    if radio.State() != Ok(desired) {
        return Err(Fault::Rejected);
    }
    Ok(())
}

// Enumerate locally installed Bluetooth device roots, not UUID service
// children. This is a cache read and never starts an over-the-air inquiry.
fn paired() -> Outcome<Vec<Peer>> {
    use windows::{
        Win32::Devices::{DeviceAndDriverInstallation::*, Properties::*},
        core::{GUID, PCWSTR, w},
    };
    let mut rows = std::collections::BTreeMap::new();
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    // SAFETY: CM list sizes are UTF-16 counts. Property sizes are byte counts.
    // All buffers belong to this worker and no device handles are retained.
    unsafe {
        for filter in [w!("BTHENUM"), w!("BTHLE")] {
            let mut n = 0;
            if CM_Get_Device_ID_List_SizeW(&mut n, filter, flags) != CR_SUCCESS
                || !(2..=1_048_576).contains(&n)
            {
                continue;
            }
            let mut buf = vec![0u16; n as usize];
            if CM_Get_Device_ID_ListW(filter, &mut buf, flags) != CR_SUCCESS {
                continue;
            }
            for path in buf.split(|&v| v == 0).filter(|s| !s.is_empty()) {
                let id = String::from_utf16_lossy(path);
                let upper = id.to_ascii_uppercase();
                if !upper.starts_with(r"BTHENUM\DEV_") && !upper.starts_with(r"BTHLE\DEV_") {
                    continue;
                }
                let mut node = 0;
                if CM_Locate_DevNodeW(&mut node, PCWSTR(path.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
                    != CR_SUCCESS
                {
                    continue;
                }
                let mut name = [0u16; 512];
                let mut ty = Default::default();
                let mut size = size_of_val(&name) as u32;
                if CM_Get_DevNode_PropertyW(
                    node,
                    &DEVPKEY_Device_FriendlyName,
                    &mut ty,
                    Some(name.as_mut_ptr().cast()),
                    &mut size,
                    0,
                ) != CR_SUCCESS
                    || ty != DEVPROP_TYPE_STRING
                {
                    continue;
                }
                let name = String::from_utf16_lossy(
                    &name[..name.iter().position(|&u| u == 0).unwrap_or(name.len())],
                );
                if name.trim().is_empty() {
                    continue;
                }
                let mut guid = GUID::zeroed();
                size = size_of_val(&guid) as u32;
                let container = if CM_Get_DevNode_PropertyW(
                    node,
                    &DEVPKEY_Device_ContainerId,
                    &mut ty,
                    Some((&raw mut guid).cast()),
                    &mut size,
                    0,
                ) == CR_SUCCESS
                    && ty == DEVPROP_TYPE_GUID
                    && guid != GUID::zeroed()
                {
                    format!("{guid:?}")
                } else {
                    id.clone()
                };
                let mut v = 0u8;
                size = 1;
                let connected = if CM_Get_DevNode_PropertyW(
                    node,
                    &DEVPKEY_DeviceContainer_IsConnected,
                    &mut ty,
                    Some(&mut v),
                    &mut size,
                    0,
                ) == CR_SUCCESS
                    && ty == DEVPROP_TYPE_BOOLEAN
                {
                    Some(v != 0)
                } else {
                    None
                };
                rows.entry(container.clone()).or_insert(Peer {
                    container,
                    name,
                    id,
                    connected,
                    battery: None,
                });
            }
        }
    }
    let mut list: Vec<_> = rows.into_values().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}
fn nearby() -> WinResult<Vec<Peer>> {
    use crate::accessories::worker::{
        AEP, AEP_CONTAINER, BATTERY, CONNECTED, battery_percent, container, property,
    };
    let query = AEP.replace("Boolean#True", "Boolean#False");
    let props: IIterable<HSTRING> =
        vec![CONNECTED.into(), AEP_CONTAINER.into(), BATTERY.into()].into();
    // FindAllAsync on AEPs may wait for the entire Bluetooth discovery
    // cycle. Stream Added events instead and bound a single snapshot.
    let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(query),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )?;
    let (tx, rx) = mpsc::sync_channel(256);
    let added = tx.clone();
    let token = watcher.Added(&TypedEventHandler::new(
        move |_, a: windows::core::Ref<DeviceInformation>| {
            if let Some(d) = a.as_ref() {
                let _ = added.try_send(Some(d.clone()));
            }
            Ok(())
        },
    ))?;
    let done = watcher.EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
        let _ = tx.try_send(None);
        Ok(())
    }))?;
    watcher.Start()?;
    let until = std::time::Instant::now() + Duration::from_millis(5000);
    let mut list = Vec::new();
    loop {
        let remaining = until.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Ok(Some(info)) = rx.recv_timeout(remaining) {
            list.push(info)
        } else {
            break;
        }
    }
    let _ = watcher.Stop();
    let _ = watcher.RemoveAdded(token);
    let _ = watcher.RemoveEnumerationCompleted(done);
    let mut by_id = std::collections::BTreeMap::<String, Peer>::new();
    for info in list {
        let Ok(name) = info.Name() else { continue };
        let name = name.to_string_lossy();
        if name.trim().is_empty() {
            continue;
        }
        let Ok(id) = info.Id() else { continue };
        let id = id.to_string_lossy();
        let key = container(&info, AEP_CONTAINER).unwrap_or_else(|| id.clone());
        let connected = property(&info, CONNECTED).and_then(|p| p.GetBoolean().ok());
        let battery = battery_percent(&info);
        if let Some(existing) = by_id.get_mut(&key) {
            existing.battery = existing.battery.or(battery);
            if connected == Some(true) {
                existing.connected = connected
            }
        } else {
            by_id.insert(
                key.clone(),
                Peer {
                    container: key,
                    name,
                    id,
                    connected,
                    battery,
                },
            );
        }
    }
    let mut rows: Vec<_> = by_id.into_values().collect();
    rows.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    Ok(rows)
}
fn pair(id: &str) -> WinResult<DevicePairingResultStatus> {
    let props: IIterable<HSTRING> = Vec::<HSTRING>::new().into();
    let info = DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
        &HSTRING::from(id),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )?
    .join()?;
    info.Pairing()?.PairAsync()?.join()?.Status()
}

#[derive(Clone, Debug)]
pub(super) struct Level {
    key: String,
    pub internal: bool,
    pub percent: u8,
    monitor: isize,
}
#[cfg(test)]
pub(super) fn sample_level() -> Level {
    Level {
        key: String::new(),
        internal: false,
        percent: 63,
        monitor: 0,
    }
}
struct Physical(PHYSICAL_MONITOR);
impl Drop for Physical {
    fn drop(&mut self) {
        // SAFETY: This handle was returned for this physical monitor.
        unsafe {
            let _ = DestroyPhysicalMonitor(self.0.hPhysicalMonitor);
        }
    }
}
fn scaled(min: u32, max: u32, percent: u8) -> u32 {
    min + (u64::from(max.saturating_sub(min)) * u64::from(percent.min(100)) / 100) as u32
}
fn brightness(point: POINT, change: Option<(Level, u8)>) -> Outcome<Level> {
    // SAFETY: Query the monitor at the invoking bar. All writes are explicit,
    // bounded to its own reported range and never target a clone group.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        if monitor.0.is_null()
            || change
                .as_ref()
                .is_some_and(|(old, _)| old.monitor != monitor.0 as isize)
        {
            return Err(Fault::Changed);
        }
        let key = backlight::device(monitor).ok_or(Fault::Unsupported)?;
        if change.as_ref().is_some_and(|(old, _)| old.key != key) {
            return Err(Fault::Changed);
        }
        let mut count = 0;
        GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count)
            .map_err(|_| Fault::Unsupported)?;
        if count != 1 {
            return Err(Fault::Unsupported);
        }
        if change.as_ref().is_none_or(|(old, _)| old.internal) {
            match backlight::internal(&key, change.as_ref().map(|(_, v)| *v)) {
                Ok(percent) => {
                    return Ok(Level {
                        key,
                        internal: true,
                        percent,
                        monitor: monitor.0 as isize,
                    });
                }
                Err(Fault::Unsupported) if change.is_none() => {}
                Err(e) => return Err(e),
            }
        }
        let mut physical = [PHYSICAL_MONITOR::default()];
        GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical).map_err(|_| Fault::Unsupported)?;
        let guard = Physical(physical[0]);
        let handle = guard.0.hPhysicalMonitor;
        // Some displays omit MC_CAPS_BRIGHTNESS yet expose a valid
        // luminance range. Use an actual read before permitting any write.
        let read = || {
            let (mut min, mut value, mut max) = (0, 0, 0);
            if GetMonitorBrightness(handle, &mut min, &mut value, &mut max) == 0
                || max <= min
                || !(min..=max).contains(&value)
            {
                return Err(Fault::Unsupported);
            }
            Ok((min, value, max))
        };
        let (min, value, max) = read()?;
        let value = if let Some((_, v)) = change {
            if SetMonitorBrightness(handle, scaled(min, max, v)) == 0 {
                return Err(Fault::Rejected);
            }
            read()?.1
        } else {
            value
        };
        Ok(Level {
            key,
            internal: false,
            percent: ((u64::from(value.saturating_sub(min)) * 100 / u64::from(max - min)).min(100))
                as u8,
            monitor: monitor.0 as isize,
        })
    }
}

pub(super) fn run(page: Page, job: Job, point: POINT) -> (Snapshot, Option<Fault>) {
    let mut state = Snapshot::default();
    let scan = matches!(job, Job::Scan);
    let mut light = None;
    let result = match job {
        Job::Read | Job::Scan => Ok(()),
        Job::Network(n, password, remember) => wlan::change(&n, password, remember),
        Job::Radio(wifi, enabled, access) => set_radio(wifi, enabled, access),
        Job::Pair(id) => match pair(&id) {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => {
                Ok(())
            }
            _ => Err(Fault::Rejected),
        },
        Job::Output(id) => {
            if !audio_devices::devices(audio_devices::Flow::Output)
                .iter()
                .any(|d| d.id == id)
            {
                Err(Fault::Changed)
            } else {
                audio_devices::set_default(&id).map_err(|_| Fault::Rejected)
            }
        }
        Job::Brightness(prev, value) => {
            light = Some((prev, value));
            Ok(())
        }
    };
    let read = (|| -> Outcome<()> {
        if matches!(
            page,
            Page::Home | Page::Wifi | Page::Bluetooth | Page::Nearby
        ) && let Ok(list) = radios()
        {
            state.wifi = is_on(&list, true);
            state.bluetooth = is_on(&list, false);
            if state.bluetooth == Some(true) && !matches!(page, Page::Wifi) {
                state.guard = input::check();
            }
        }
        match page {
            Page::Wifi if state.wifi != Some(false) => state.networks = wlan::list(scan)?,
            Page::Bluetooth if state.bluetooth != Some(false) => {
                state.peers = paired()?;
            }
            Page::Nearby if state.bluetooth != Some(false) => {
                state.peers = nearby().map_err(|_| Fault::Unavailable)?
            }
            Page::Sound => state.outputs = audio_devices::devices(audio_devices::Flow::Output),
            Page::Display => state.brightness = Some(brightness(point, light)?),
            _ => {}
        }
        Ok(())
    })();
    (state, result.and(read).err())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_never_exceeds_reported_range() {
        assert_eq!(scaled(20, 120, 0), 20);
        assert_eq!(scaled(20, 120, 50), 70);
        assert_eq!(scaled(20, 120, 255), 120);
        assert_eq!(scaled(0, u32::MAX, 100), u32::MAX);
    }
}
