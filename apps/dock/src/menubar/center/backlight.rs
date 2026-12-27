//! Laptop brightness is exposed via WMI. Match the physical instance to
//! the calling monitor, never pick the first panel on a multi-screen system.
use super::service::{Fault, Outcome};
use windows::{
    Win32::{
        Graphics::Gdi::{
            DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, HMONITOR,
            MONITORINFOEXW,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE,
                RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
            },
            Variant::VARIANT,
            Wmi::*,
        },
        UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME,
    },
    core::{BSTR, PCWSTR, w},
};

pub(super) fn device(monitor: HMONITOR) -> Option<String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut key = None;
    // SAFETY: Windows populates these fixed-size, correctly sized records.
    unsafe {
        if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
            return None;
        }
        for index in 0..20 {
            let mut d = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            if !EnumDisplayDevicesW(
                PCWSTR(info.szDevice.as_ptr()),
                index,
                &mut d,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
            .as_bool()
            {
                break;
            }
            if !d.StateFlags.contains(DISPLAY_DEVICE_ACTIVE) {
                continue;
            }
            if key.is_some() {
                return None;
            }
            let path =
                String::from_utf16_lossy(&d.DeviceID[..d.DeviceID.iter().position(|v| *v == 0)?]);
            let path = path.strip_prefix(r"\\?\")?.split("#{").next()?;
            key = Some(path.replace('#', r"\").to_ascii_uppercase());
        }
    }
    key
}

fn matches_instance(device: &str, name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name == device
        || name
            .strip_prefix(device)
            .and_then(|s| s.strip_prefix('_'))
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}
fn value(row: &IWbemClassObject, name: PCWSTR) -> Option<VARIANT> {
    let mut v = VARIANT::default();
    // SAFETY: The parameters are static property names and an initialized variant.
    unsafe { row.Get(name, 0, &mut v, None, None) }.ok()?;
    Some(v)
}
fn find(s: &IWbemServices, query: &str, key: &str) -> Option<IWbemClassObject> {
    // SAFETY: The proxy and enumerator share this worker's COM apartment.
    unsafe {
        let it = s
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        for _ in 0..8 {
            let mut rows = [None];
            let mut count = 0;
            it.Next(650, &mut rows, &mut count).ok().ok()?;
            let row = rows[0].take()?;
            let name = BSTR::try_from(&value(&row, w!("InstanceName"))?)
                .ok()?
                .to_string();
            if matches_instance(key, &name) {
                return Some(row);
            }
        }
    }
    None
}

const READ: &str = "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE";
fn read(s: &IWbemServices, key: &str) -> Option<u8> {
    let row = find(s, READ, key)?;
    let v = u32::try_from(&value(&row, w!("CurrentBrightness"))?).ok()?;
    (v <= 100).then_some(v as u8)
}
fn connect() -> Option<IWbemServices> {
    // SAFETY: Current user, local WMI only. No process-wide security changes.
    unsafe {
        let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = BSTR::default();
        let s = loc
            .ConnectServer(
                &BSTR::from(r"ROOT\WMI"),
                &empty,
                &empty,
                &empty,
                0,
                &empty,
                None,
            )
            .ok()?;
        CoSetProxyBlanket(
            &s,
            10,
            0,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .ok()?;
        Some(s)
    }
}
pub(super) fn internal(key: &str, write: Option<u8>) -> Outcome<u8> {
    let s = connect().ok_or(Fault::Unsupported)?;
    let percent = read(&s, key).ok_or(Fault::Unsupported)?;
    let Some(level) = write else {
        return Ok(percent);
    };
    let methods = find(
        &s,
        "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
        key,
    )
    .ok_or(Fault::Unsupported)?;
    let path = BSTR::try_from(&value(&methods, w!("__PATH")).ok_or(Fault::Unsupported)?)
        .map_err(|_| Fault::Unsupported)?;
    // SAFETY: Obtain the parameter types from WMI, call only the matching active panel.
    unsafe {
        let mut class = None;
        let mut args = None;
        s.GetObject(
            &BSTR::from("WmiMonitorBrightnessMethods"),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            Some(&mut class),
            None,
        )
        .map_err(|_| Fault::Unsupported)?;
        class
            .ok_or(Fault::Unsupported)?
            .GetMethod(w!("WmiSetBrightness"), 0, &mut args, std::ptr::null_mut())
            .map_err(|_| Fault::Unsupported)?;
        let input = args
            .ok_or(Fault::Unsupported)?
            .SpawnInstance(0)
            .map_err(|_| Fault::Unsupported)?;
        input
            .Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)
            .map_err(|_| Fault::Rejected)?;
        input
            .Put(w!("Brightness"), 0, &VARIANT::from(level.min(100)), 0)
            .map_err(|_| Fault::Rejected)?;
        let mut output = None;
        s.ExecMethod(
            &path,
            &BSTR::from("WmiSetBrightness"),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            &input,
            Some(&mut output),
            None,
        )
        .map_err(|_| Fault::Rejected)?;
        if output
            .and_then(|row| value(&row, w!("ReturnValue")))
            .and_then(|v| u32::try_from(&v).ok())
            != Some(0)
        {
            return Err(Fault::Rejected);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(80));
    read(&s, key).ok_or(Fault::Changed)
}
#[cfg(test)]
mod tests {
    #[test]
    fn only_exact_display_instances() {
        assert!(super::matches_instance("DISPLAY\\A", "display\\a_0"));
        assert!(!super::matches_instance("DISPLAY\\A", "display\\aa_0"));
        assert!(!super::matches_instance("DISPLAY\\A", "display\\a_0x"));
    }
}
