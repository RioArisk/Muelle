//! Native WLAN. Read cached networks on entry; active scans are explicit.
//! Based on crafter-station/Muelle #141. Bind actions to the interface and
//! raw SSID the user saw; never merge a secured network with an open namesake.
use super::service::Fault;
use std::{
    collections::HashMap,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, HANDLE},
        NetworkManagement::WiFi::*,
    },
    core::{GUID, HSTRING, PCWSTR},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Network {
    pub ssid: String,
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
    pub profile: String,
    pub interface: GUID,
    raw: Vec<u8>,
    auth: DOT11_AUTH_ALGORITHM,
    cipher: DOT11_CIPHER_ALGORITHM,
    available: bool,
}

fn code(err: u32) -> Fault {
    if err == ERROR_ACCESS_DENIED.0 {
        Fault::Location
    } else {
        Fault::Unavailable
    }
}

type Event = (GUID, u32);
static OBSERVERS: OnceLock<Mutex<HashMap<usize, SyncSender<Event>>>> = OnceLock::new();
static SEQ: AtomicUsize = AtomicUsize::new(1);

// The context is a token, never a pointer to a caller's stack. A late callback
// can only reach its own queue. No Shell, WLAN, COM or UI calls under this lock.
unsafe extern "system" fn notified(ptr: *mut L2_NOTIFICATION_DATA, ctx: *mut core::ffi::c_void) {
    // SAFETY: The WLAN service owns and supplies this record for this call.
    let Some(data) = (unsafe { ptr.as_ref() }) else {
        return;
    };
    if data.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM
        && let Some(map) = OBSERVERS.get()
        && let Ok(guard) = map.lock()
        && let Some(tx) = guard.get(&(ctx as usize))
    {
        let _ = tx.try_send((data.InterfaceGuid, data.NotificationCode));
    }
}
struct Client(HANDLE, usize, Receiver<Event>);
impl Drop for Client {
    fn drop(&mut self) {
        if let Some(m) = OBSERVERS.get()
            && let Ok(mut g) = m.lock()
        {
            g.remove(&self.1);
        }
        // SAFETY: This worker is the sole owner of the session.
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}
impl Client {
    fn open(events: bool) -> Result<Self, Fault> {
        let mut version = 0;
        let mut handle = HANDLE::default();
        // SAFETY: Writable outputs for the handle and negotiated version.
        let rc = unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) };
        if rc != 0 {
            return Err(code(rc));
        }
        let token = SEQ.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::sync_channel(32);
        let c = Self(handle, token, rx);
        if events {
            OBSERVERS
                .get_or_init(Mutex::default)
                .lock()
                .map_err(|_| Fault::Unavailable)?
                .insert(token, tx);
            // SAFETY: Only ACM events. The token is opaque and never dereferenced.
            let rc = unsafe {
                WlanRegisterNotification(
                    handle,
                    WLAN_NOTIFICATION_SOURCE_ACM,
                    false,
                    Some(notified),
                    Some(token as *const _),
                    None,
                    None,
                )
            };
            if rc != 0 {
                return Err(code(rc));
            }
        }
        Ok(c)
    }
    fn interfaces(&self) -> Vec<GUID> {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: A live handle; Windows allocates the list, freed below.
        if unsafe { WlanEnumInterfaces(self.0, None, &mut list) } != 0 || list.is_null() {
            return Vec::new();
        }
        // SAFETY: Windows fills `dwNumberOfItems` entries after the header.
        let guids = unsafe {
            let count = (*list).dwNumberOfItems as usize;
            let first = (&raw const (*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
            std::slice::from_raw_parts(first, count)
                .iter()
                .map(|info| info.InterfaceGuid)
                .collect()
        };
        // SAFETY: Allocated by WlanEnumInterfaces above.
        unsafe { WlanFreeMemory(list.cast()) };
        guids
    }

    fn networks(&self, interface: GUID) -> Result<Vec<Network>, u32> {
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        // SAFETY: A live handle and an interface it listed; Windows allocates
        // the list, freed below.
        let status = unsafe {
            WlanGetAvailableNetworkList(self.0, &raw const interface, 0, None, &mut list)
        };
        if status != 0 || list.is_null() {
            return Err(status);
        }
        // SAFETY: Windows fills `dwNumberOfItems` entries after the header.
        let networks = unsafe {
            let count = (*list).dwNumberOfItems as usize;
            let first = (&raw const (*list).Network).cast::<WLAN_AVAILABLE_NETWORK>();
            std::slice::from_raw_parts(first, count)
                .iter()
                .map(|entry| network(entry, interface))
                .collect()
        };
        // SAFETY: Allocated by WlanGetAvailableNetworkList above.
        unsafe { WlanFreeMemory(list.cast()) };
        Ok(networks)
    }

    fn wait_for(
        &self,
        iface: GUID,
        codes: &[WLAN_NOTIFICATION_ACM],
        until: Instant,
    ) -> Result<u32, Fault> {
        while Instant::now() < until {
            let (id, ev) = self
                .2
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .map_err(|_| Fault::Timeout)?;
            if id == iface && codes.iter().any(|c| c.0 as u32 == ev) {
                return Ok(ev);
            }
        }
        Err(Fault::Timeout)
    }
}
#[cfg(test)]
pub(super) fn fixture(connected: bool) -> Network {
    let mut n = network(&WLAN_AVAILABLE_NETWORK::default(), GUID::zeroed());
    n.connected = connected;
    n.ssid = "网络 · Wireless".into();
    n.secured = true;
    n.signal = 98;
    n
}
fn network(entry: &WLAN_AVAILABLE_NETWORK, interface: GUID) -> Network {
    let profile_len = entry
        .strProfileName
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(entry.strProfileName.len());
    Network {
        interface,
        auth: entry.dot11DefaultAuthAlgorithm,
        cipher: entry.dot11DefaultCipherAlgorithm,
        raw: entry.dot11Ssid.ucSSID[..(entry.dot11Ssid.uSSIDLength as usize).min(32)].to_vec(),
        available: entry.bNetworkConnectable.as_bool(),
        ssid: ssid(&entry.dot11Ssid),
        signal: entry.wlanSignalQuality.min(100) as u8,
        secured: entry.bSecurityEnabled.as_bool(),
        connected: entry.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
        profile: if entry.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 {
            String::from_utf16_lossy(&entry.strProfileName[..profile_len])
        } else {
            String::new()
        },
    }
}

fn ssid(ssid: &DOT11_SSID) -> String {
    let len = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
    String::from_utf8_lossy(&ssid.ucSSID[..len]).into_owned()
}

pub(super) fn list(scan: bool) -> Result<Vec<Network>, Fault> {
    let c = Client::open(scan)?;
    let adapters = c.interfaces();
    if adapters.is_empty() {
        return Err(Fault::Unavailable);
    }
    let mut all = vec![];
    for iface in adapters {
        if scan {
            // SAFETY: A live adapter. A broadcast scan, no active SSID probe.
            let rc = unsafe { WlanScan(c.0, &iface, None, None, None) };
            if rc != 0 {
                return Err(code(rc));
            }
            let ev = c.wait_for(
                iface,
                &[
                    wlan_notification_acm_scan_complete,
                    wlan_notification_acm_scan_fail,
                ],
                Instant::now() + Duration::from_secs(6),
            )?;
            if ev == wlan_notification_acm_scan_fail.0 as u32 {
                return Err(Fault::Unavailable);
            }
        }
        all.extend(
            c.networks(iface)
                .map_err(code)?
                .into_iter()
                .filter(|n| !n.raw.is_empty()),
        );
    }
    all.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.signal.cmp(&a.signal))
            .then(a.ssid.cmp(&b.ssid))
    });
    Ok(all)
}

impl Network {
    fn same(&self, b: &Self) -> bool {
        self.interface == b.interface
            && self.raw == b.raw
            && self.secured == b.secured
            && self.auth == b.auth
            && self.cipher == b.cipher
            && self.profile == b.profile
    }
    pub fn can_join(&self) -> bool {
        self.available && !self.profile.is_empty()
    }
}

pub(super) fn change(chosen: &Network) -> Result<(), Fault> {
    let c = Client::open(true)?;
    let id = chosen.interface;
    let current = c
        .networks(id)
        .map_err(code)?
        .into_iter()
        .find(|n| n.same(chosen))
        .ok_or(Fault::Changed)?;
    if current.connected != chosen.connected {
        return Err(Fault::Changed);
    }
    let rc = if current.connected {
        // SAFETY: Revalidated the active connection on this exact interface.
        unsafe { WlanDisconnect(c.0, &id, None) }
    } else {
        if !current.can_join() {
            return Err(Fault::Changed);
        }
        let profile = HSTRING::from(&current.profile);
        let args = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile.as_ptr()),
            dot11BssType: dot11_BSS_type_infrastructure,
            ..Default::default()
        };
        // SAFETY: Only an existing Windows-managed profile, no password/XML.
        unsafe { WlanConnect(c.0, &id, &args, None) }
    };
    if rc != 0 {
        return Err(Fault::Rejected);
    }
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let event = c.wait_for(
            id,
            &[
                wlan_notification_acm_connection_complete,
                wlan_notification_acm_connection_attempt_fail,
                wlan_notification_acm_disconnected,
            ],
            until,
        );
        let now = c.networks(id).map_err(code)?;
        let connected = now.iter().any(|n| n.same(chosen) && n.connected);
        if connected != chosen.connected {
            return Ok(());
        }
        let event = event?;
        if event == wlan_notification_acm_connection_attempt_fail.0 as u32
            || event == wlan_notification_acm_connection_complete.0 as u32
        {
            return Err(Fault::Rejected);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_are_not_merged_by_display_name() {
        let mut n = network(&WLAN_AVAILABLE_NETWORK::default(), GUID::zeroed());
        n.ssid = "Guest".into();
        let mut twin = n.clone();
        twin.secured = true;
        assert!(!n.same(&twin));
        twin = n.clone();
        twin.auth.0 = 1;
        assert!(!n.same(&twin));
        twin = n.clone();
        twin.interface = GUID::from_u128(1);
        assert!(!n.same(&twin));
        twin = n.clone();
        twin.raw = vec![0xff];
        assert!(!n.same(&twin));
        assert!(!n.can_join());
    }
}
