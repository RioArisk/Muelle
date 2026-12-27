//! Determine dependencies from *present* Raw Input collections. A paired
//! device is not necessarily connected. A Bluetooth radio may itself be USB,
//! so inspect parents nearest-first, never just the root bus.
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::*,
            Properties::{DEVPKEY_Device_InstanceId, DEVPROP_TYPE_STRING},
        },
        Foundation::HANDLE,
        UI::Input::*,
    },
    core::PCWSTR,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Guard {
    #[default]
    Unknown,
    Safe,
    Keyboard,
    Pointer,
    Both,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bus {
    Bluetooth,
    Local,
    Virtual,
    Unknown,
}
#[derive(Debug, Default)]
struct Sources {
    bluetooth: bool,
    local: bool,
    unknown: bool,
}
impl Sources {
    fn add(&mut self, b: Bus) {
        match b {
            Bus::Bluetooth => self.bluetooth = true,
            Bus::Local => self.local = true,
            Bus::Unknown => self.unknown = true,
            Bus::Virtual => {}
        }
    }
    fn at_risk(&self) -> bool {
        !self.local && self.bluetooth
    }
}
fn decide(keyboard: &Sources, pointer: &Sources) -> Guard {
    match (keyboard.at_risk(), pointer.at_risk()) {
        (true, true) => Guard::Both,
        (true, false) => Guard::Keyboard,
        (false, true) => Guard::Pointer,
        _ if (!keyboard.local && keyboard.unknown)
            || (!pointer.local && pointer.unknown)
            || (!keyboard.local && !pointer.local) =>
        {
            Guard::Unknown
        }
        _ => Guard::Safe,
    }
}
fn bus(id: &str) -> Option<Bus> {
    let id = id.to_ascii_uppercase();
    let prefix = id.split('\\').next()?;
    match prefix {
        "BTHENUM" | "BTHLEDEVICE" | "BTHLE" | "BTH" | "BTHHFENUM" => Some(Bus::Bluetooth),
        "USB" | "ACPI" | "I2C" | "I8042PRT" | "SPI" => Some(Bus::Local),
        "ROOT" | "SWD" | "VMBUS" | "RDPBUS" => Some(Bus::Virtual),
        _ => None,
    }
}
fn transport(h: HANDLE) -> Bus {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: All output buffers are owned by this function. Raw Input uses
    // UTF-16 units for RIDI_DEVICENAME and CM uses bytes for property data.
    unsafe {
        if GetRawInputDeviceInfoW(
            Some(h),
            RIDI_DEVICENAME,
            Some(path.as_mut_ptr().cast()),
            &mut len,
        ) == u32::MAX
            || !path.contains(&0)
            || path[0] == 0
        {
            return Bus::Unknown;
        }
        let mut id = [0u16; 512];
        let mut kind = Default::default();
        let mut size = size_of_val(&id) as u32;
        if CM_Get_Device_Interface_PropertyW(
            PCWSTR(path.as_ptr()),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(id.as_mut_ptr().cast()),
            &mut size,
            0,
        ) != CR_SUCCESS
            || kind != DEVPROP_TYPE_STRING
            || !id.contains(&0)
        {
            // Some drivers expose only the device-interface symbolic link.
            // Resolve its instance through CM rather than classifying a VID.
            let link = String::from_utf16_lossy(
                &path[..path.iter().position(|&v| v == 0).unwrap_or(path.len())],
            );
            let Some(base) = link
                .strip_prefix(r"\\?\")
                .or_else(|| link.strip_prefix(r"\??\"))
            else {
                return Bus::Unknown;
            };
            let Some((instance, _)) = base.split_once("#{") else {
                return Bus::Unknown;
            };
            let instance = instance.replace('#', r"\");
            let n = instance.encode_utf16().count();
            if n >= id.len() {
                return Bus::Unknown;
            }
            id.fill(0);
            for (out, u) in id.iter_mut().zip(instance.encode_utf16()) {
                *out = u
            }
        }
        let mut node = 0;
        if CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            != CR_SUCCESS
        {
            return Bus::Unknown;
        }
        for _ in 0..16 {
            if CM_Get_Device_IDW(node, &mut id, 0) != CR_SUCCESS {
                break;
            }
            let end = id.iter().position(|&u| u == 0).unwrap_or(id.len());
            if let Some(bus) = bus(&String::from_utf16_lossy(&id[..end])) {
                return bus;
            }
            if CM_Get_Parent(&mut node, node, 0) != CR_SUCCESS {
                break;
            }
        }
    }
    Bus::Unknown
}

fn devices() -> Option<Vec<RAWINPUTDEVICELIST>> {
    let size = size_of::<RAWINPUTDEVICELIST>() as u32;
    for _ in 0..3 {
        let mut count = 0;
        // SAFETY: Query required length, then allocate that many records. A
        // hot plug can change it between calls, in which case retry.
        unsafe {
            if GetRawInputDeviceList(None, &mut count, size) == u32::MAX
                || count == 0
                || count > 4096
            {
                return None;
            }
            let mut rows = vec![RAWINPUTDEVICELIST::default(); count as usize];
            let got = GetRawInputDeviceList(Some(rows.as_mut_ptr()), &mut count, size);
            if got as usize <= rows.len() {
                rows.truncate(got as usize);
                return Some(rows);
            }
        }
    }
    None
}
pub(super) fn check() -> Guard {
    let Some(devices) = devices() else {
        return Guard::Unknown;
    };
    let (mut keyboard, mut pointer) = (Sources::default(), Sources::default());
    for d in devices {
        if d.hDevice.is_invalid() {
            continue;
        }
        let mut n = size_of::<RID_DEVICE_INFO>() as u32;
        let mut info = RID_DEVICE_INFO {
            cbSize: n,
            ..Default::default()
        };
        // SAFETY: Windows fills a sized record. Only inspect its tagged member.
        let ok = unsafe {
            GetRawInputDeviceInfoW(
                Some(d.hDevice),
                RIDI_DEVICEINFO,
                Some((&raw mut info).cast()),
                &mut n,
            )
        } != u32::MAX
            && d.dwType == info.dwType;

        match d.dwType {
            RIM_TYPEKEYBOARD => {
                let b = transport(d.hDevice);
                // Do not count a media-only collection as a backup keyboard.
                if b != Bus::Local
                    || (ok && unsafe { info.Anonymous.keyboard.dwNumberOfKeysTotal } >= 30)
                {
                    keyboard.add(b)
                }
            }
            RIM_TYPEMOUSE => pointer.add(transport(d.hDevice)),
            RIM_TYPEHID if ok => {
                let hid = unsafe { info.Anonymous.hid };
                if hid.usUsagePage == 0x0d && hid.usUsage == 5 {
                    pointer.add(transport(d.hDevice))
                }
            }
            _ => {}
        }
    }

    decide(&keyboard, &pointer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_fallbacks_for_keyboard_and_pointing_device() {
        let (mut k, mut m) = (Sources::default(), Sources::default());
        assert_eq!(decide(&k, &m), Guard::Unknown);
        k.add(Bus::Bluetooth);
        m.add(Bus::Bluetooth);
        k.add(Bus::Virtual);
        assert_eq!(decide(&k, &m), Guard::Both);
        k.add(Bus::Local);
        assert_eq!(decide(&k, &m), Guard::Pointer);
        m.add(Bus::Local);
        assert_eq!(decide(&k, &m), Guard::Safe);
        assert_eq!(bus(r"BTHLEDEVICE\xyz"), Some(Bus::Bluetooth));
        assert_eq!(bus(r"BTHENUM\xyz"), Some(Bus::Bluetooth));
        assert_eq!(bus(r"HID\xyz"), None);
        assert_eq!(bus(r"ACPI\PNP0303"), Some(Bus::Local));
    }
}
