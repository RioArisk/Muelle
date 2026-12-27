//! Bounded background operations. Snapshots contain public device state only.
//! Never read Wi-Fi keys or persist network or Bluetooth identifiers.
use super::{Page, wlan};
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
    Network(wlan::Network),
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

fn devices(nearby: bool) -> WinResult<Vec<Peer>> {
    use crate::accessories::worker::{
        AEP, AEP_CONTAINER, BATTERY, CONNECTED, battery_percent, container, property,
    };
    let query = if nearby {
        AEP.replace("Boolean#True", "Boolean#False")
    } else {
        AEP.to_owned()
    };
    let props: IIterable<HSTRING> =
        vec![CONNECTED.into(), AEP_CONTAINER.into(), BATTERY.into()].into();
    let list = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &HSTRING::from(query),
        &props,
        DeviceInformationKind::AssociationEndpoint,
    )?
    .join()?;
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

#[derive(Clone, Copy, Debug)]
pub(super) struct Level {
    pub percent: u8,
    monitor: isize,
}
#[cfg(test)]
pub(super) fn sample_level() -> Level {
    Level {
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
        if monitor.0.is_null() || change.is_some_and(|(old, _)| old.monitor != monitor.0 as isize) {
            return Err(Fault::Changed);
        }
        let mut count = 0;
        GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count)
            .map_err(|_| Fault::Unsupported)?;
        if count != 1 {
            return Err(Fault::Unsupported);
        }
        let mut physical = [PHYSICAL_MONITOR::default()];
        GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical).map_err(|_| Fault::Unsupported)?;
        let guard = Physical(physical[0]);
        let handle = guard.0.hPhysicalMonitor;
        let (mut caps, mut temp) = (0, 0);
        if GetMonitorCapabilities(handle, &mut caps, &mut temp) == 0
            || caps & MC_CAPS_BRIGHTNESS == 0
        {
            return Err(Fault::Unsupported);
        }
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
        Job::Network(n) => wlan::change(&n),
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
        }
        match page {
            Page::Wifi if state.wifi != Some(false) => state.networks = wlan::list(scan)?,
            Page::Bluetooth | Page::Nearby if state.bluetooth != Some(false) => {
                state.peers = devices(page == Page::Nearby).map_err(|_| Fault::Unavailable)?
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
