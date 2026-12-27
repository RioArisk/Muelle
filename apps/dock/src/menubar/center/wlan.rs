//! Native WLAN. Deliver the cache first, then refresh it after a bounded scan.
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
use zeroize::Zeroizing;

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
    n.raw = n.ssid.as_bytes().to_vec();
    n.auth = DOT11_AUTH_ALGO_RSNA_PSK;
    n.cipher = DOT11_CIPHER_ALGO_CCMP;
    n.available = true;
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

// Reopening the popup while a scan is in flight should not issue another
// broadcast request or race its completion notification.
static LAST_SCAN: Mutex<Option<Instant>> = Mutex::new(None);
pub(super) fn list(scan: bool) -> Result<Vec<Network>, Fault> {
    let mut guard = if scan {
        Some(LAST_SCAN.lock().map_err(|_| Fault::Unavailable)?)
    } else {
        None
    };
    let scan = guard
        .as_ref()
        .is_some_and(|last| last.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)));
    let c = Client::open(scan)?;
    let adapters = c.interfaces();
    let mut failed = Fault::Unavailable;
    let mut any = false;
    let mut all = Vec::new();
    // Request all scans together. An unplugged secondary adapter must
    // never blank the primary's list. Preserve the last usable cache.
    let mut scheduled = Vec::new();
    if scan {
        for &iface in &adapters {
            // SAFETY: A broadcast scan, no probes for a specific SSID.
            let rc = unsafe { WlanScan(c.0, &iface, None, None, None) };
            if rc == 0 {
                scheduled.push(iface)
            } else {
                failed = code(rc)
            }
        }
        if scheduled.is_empty() {
            return Err(failed);
        }
        let until = Instant::now() + Duration::from_secs(5);
        let mut success = false;
        while !scheduled.is_empty() {
            let Ok((id, ev)) =
                c.2.recv_timeout(until.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            if ev == wlan_notification_acm_scan_complete.0 as u32
                || ev == wlan_notification_acm_scan_fail.0 as u32
            {
                success |=
                    scheduled.contains(&id) && ev == wlan_notification_acm_scan_complete.0 as u32;
                scheduled.retain(|&i| i != id);
            }
        }
        if success && let Some(last) = guard.as_mut() {
            **last = Some(Instant::now());
        }
    }
    drop(guard);
    for iface in adapters {
        match c.networks(iface) {
            Ok(rows) => {
                any = true;
                all.extend(rows.into_iter().filter(|n| !n.raw.is_empty()))
            }
            Err(rc) => {
                failed = code(rc);
            }
        }
    }
    if !any {
        return Err(failed);
    }
    all.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.can_join().cmp(&a.can_join()))
            .then(b.signal.cmp(&a.signal))
            .then(a.ssid.cmp(&b.ssid))
    });
    let mut unique: Vec<Network> = Vec::new();
    for n in all {
        if !unique.iter().any(|seen| seen.same_ap(&n)) {
            unique.push(n)
        }
    }
    Ok(unique)
}
impl Network {
    fn same(&self, b: &Self) -> bool {
        self.same_ap(b) && self.profile == b.profile
    }
    pub fn can_join(&self) -> bool {
        self.available && !self.profile.is_empty()
    }
}

// Only create profiles for personal networks with an unambiguous, supported
// security suite. Never downgrade SAE or an enterprise network to an open AP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Saved,
    Open,
    Personal,
    Other,
}
impl Network {
    pub(super) fn access(&self) -> Access {
        if self.connected || self.can_join() {
            return Access::Saved;
        }
        if !self.available {
            return Access::Other;
        }
        match (self.secured, self.auth, self.cipher) {
            (false, DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_NONE) => Access::Open,
            (true, DOT11_AUTH_ALGO_RSNA_PSK | DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_CCMP) => {
                Access::Personal
            }
            _ => Access::Other,
        }
    }
    pub fn valid_password(&self, key: &[u8]) -> bool {
        self.access() == Access::Personal
            && (((8..=63).contains(&key.len()) && key.iter().all(|v| (32..=126).contains(v)))
                || (key.len() == 64
                    && self.auth == DOT11_AUTH_ALGO_RSNA_PSK
                    && key.iter().all(u8::is_ascii_hexdigit)))
    }
    fn same_ap(&self, b: &Self) -> bool {
        self.interface == b.interface
            && self.raw == b.raw
            && self.secured == b.secured
            && self.auth == b.auth
            && self.cipher == b.cipher
    }
}
fn push_xml(out: &mut Vec<u16>, ch: char) {
    let escape = match ch {
        '&' => "&amp;",
        '<' => "&lt;",
        '>' => "&gt;",
        '"' => "&quot;",
        '\'' => "&apos;",
        _ => {
            out.extend_from_slice(ch.encode_utf16(&mut [0u16; 2]));
            return;
        }
    };
    out.extend(escape.encode_utf16());
}
fn profile_name(n: &Network) -> String {
    if n.ssid.trim().is_empty()
        || n.ssid.chars().any(char::is_control)
        || std::str::from_utf8(&n.raw).is_err()
    {
        format!("Wi-Fi-{}", hex(&n.raw))
    } else {
        n.ssid.clone()
    }
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(2 * bytes.len()), |mut s, b| {
            let _ = write!(s, "{b:02X}");
            s
        })
}
fn temporary(n: &Network, key: &[u8]) -> Result<Zeroizing<Vec<u16>>, Fault> {
    let auth = match n.access() {
        Access::Open if key.is_empty() => "open",
        Access::Personal if n.valid_password(key) => {
            if n.auth == DOT11_AUTH_ALGO_WPA3_SAE {
                "WPA3SAE"
            } else {
                "WPA2PSK"
            }
        }
        _ => return Err(Fault::Unsupported),
    };
    // Reserve the entire bounded payload before appending a key. Only this
    // zeroed-on-drop UTF-16 buffer contains XML with the actual key material.
    let mut xml = Zeroizing::new(Vec::with_capacity(4096));
    xml.extend(r#"<?xml version="1.0"?><WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1"><name>"#.encode_utf16());
    for ch in profile_name(n).chars() {
        push_xml(&mut xml, ch)
    }
    let cipher = if n.secured { "AES" } else { "none" };
    xml.extend(format!("</name><SSIDConfig><SSID><hex>{}</hex></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>manual</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{cipher}</encryption><useOneX>false</useOneX></authEncryption>",hex(&n.raw)).encode_utf16());
    if n.secured {
        let kind = if key.len() == 64 {
            "networkKey"
        } else {
            "passPhrase"
        };
        xml.extend(
            format!(
                "<sharedKey><keyType>{kind}</keyType><protected>false</protected><keyMaterial>"
            )
            .encode_utf16(),
        );
        for &b in key {
            push_xml(&mut xml, char::from(b))
        }
        xml.extend("</keyMaterial></sharedKey>".encode_utf16());
    }
    xml.extend("</security></MSM></WLANProfile>".encode_utf16());
    xml.push(0);
    Ok(xml)
}
pub(super) fn change(
    chosen: &Network,
    password: Option<super::password::Password>,
    remember: bool,
) -> Result<(), Fault> {
    let c = Client::open(true)?;
    let id = chosen.interface;
    let current = c
        .networks(id)
        .map_err(code)?
        .into_iter()
        .find(|n| n.same(chosen))
        .ok_or(Fault::Changed)?;
    if current.connected != chosen.connected || current.access() != chosen.access() {
        return Err(Fault::Changed);
    }
    let temp = !current.connected && !current.can_join();
    let rc = if current.connected {
        // SAFETY: Revalidated this connection on the exact interface.
        unsafe { WlanDisconnect(c.0, &id, None) }
    } else {
        let saved = HSTRING::from(&current.profile);
        let mut params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(saved.as_ptr()),
            dot11BssType: dot11_BSS_type_infrastructure,
            ..Default::default()
        };
        let xml;
        if temp {
            xml = temporary(&current, password.as_ref().map_or(&[], |k| k.bytes()))?;
            params.wlanConnectionMode = wlan_connection_mode_temporary_profile;
            params.strProfile = PCWSTR(xml.as_ptr());
        }
        drop(password);
        // SAFETY: Profile name/XML lives through this call. Windows copies
        // the request before returning, then notifies the client asynchronously.
        unsafe { WlanConnect(c.0, &id, &params, None) }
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
        let mut connected = now.iter().any(|n| n.same_ap(chosen) && n.connected);
        if connected == chosen.connected
            && event
                .as_ref()
                .is_ok_and(|&e| e == wlan_notification_acm_connection_complete.0 as u32)
        {
            // The cache can lag a successful connection notification.
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(125));
                connected = c
                    .networks(id)
                    .map_err(code)?
                    .iter()
                    .any(|n| n.same_ap(chosen) && n.connected);
                if connected != chosen.connected {
                    break;
                }
            }
        }
        if connected != chosen.connected {
            if temp && remember && connected {
                let name = HSTRING::from(profile_name(chosen));
                // SAFETY: Persist only after success for this user. Never
                // overwrite an existing profile or read an existing key.
                let rc = unsafe {
                    WlanSaveTemporaryProfile(
                        c.0,
                        &id,
                        PCWSTR(name.as_ptr()),
                        PCWSTR::null(),
                        WLAN_PROFILE_USER | WLAN_PROFILE_CONNECTION_MODE_AUTO,
                        false,
                        None,
                    )
                };
                if rc != 0 {
                    return Err(Fault::NotSaved);
                }
            }
            return Ok(());
        }
        let event = event?;
        if event == wlan_notification_acm_connection_attempt_fail.0 as u32 {
            return Err(Fault::Rejected);
        }
        if event == wlan_notification_acm_connection_complete.0 as u32 {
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

    #[test]
    fn secure_personal_profiles_are_bound_to_raw_ssid_and_escaped() {
        let mut n = fixture(false);
        n.available = true;
        n.raw = b"A&B".to_vec();
        n.ssid = "A&B".to_string();
        n.auth = DOT11_AUTH_ALGO_RSNA_PSK;
        n.cipher = DOT11_CIPHER_ALGO_CCMP;
        assert_eq!(n.access(), Access::Personal);
        assert!(!n.valid_password(b"1234567"));
        assert!(n.valid_password(&[b'f'; 64]));
        let payload = temporary(&n, b"a<&test123")
            .ok()
            .map(|v| String::from_utf16_lossy(&v))
            .unwrap_or_default();
        assert!(
            payload.contains("<hex>412642</hex>")
                && payload.contains("a&lt;&amp;test123")
                && payload.contains("WPA2PSK")
        );
        n.auth = DOT11_AUTH_ALGO_WPA3_SAE;
        assert!(!n.valid_password(&[b'f'; 64]));
        assert!(
            temporary(&n, b"12345678")
                .is_ok_and(|v| String::from_utf16_lossy(&v).contains("WPA3SAE"))
        );
        n.auth = DOT11_AUTH_ALGO_RSNA;
        assert_eq!(n.access(), Access::Other);
        assert!(temporary(&n, b"12345678").is_err());
        n.auth = DOT11_AUTH_ALGO_80211_OPEN;
        n.cipher = DOT11_CIPHER_ALGO_NONE;
        n.secured = false;
        assert!(
            temporary(&n, b"").is_ok_and(|v| !String::from_utf16_lossy(&v).contains("sharedKey"))
        );
    }
}
