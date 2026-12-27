//! Password input for a single open form. Never put a secret into Look,
//! text/label caches, logs, process arguments or a persistent Muelle setting.
use super::wlan::Network;
use windows::Win32::{
    Foundation::{HGLOBAL, HWND},
    System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    },
};
use zeroize::{Zeroize, Zeroizing};

pub(super) struct Form {
    pub target: Network,
    pub password: Password,
    pub remember: bool,
    pub invalid: bool,
    pub selected: bool,
}
pub(super) struct Password(Zeroizing<Vec<u8>>);
impl Password {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
    fn clear(&mut self) {
        self.0.zeroize()
    }
    fn push(&mut self, u: u16) -> bool {
        if self.0.len() >= 64 || !(0x20..=0x7e).contains(&u) {
            return false;
        }
        self.0.push(u as u8);
        true
    }
}
impl Form {
    pub fn new(target: Network) -> Self {
        Self {
            target,
            password: Password(Zeroizing::new(Vec::with_capacity(64))),
            remember: true,
            invalid: false,
            selected: false,
        }
    }
    pub fn valid(&self) -> bool {
        !self.invalid && self.target.valid_password(self.password.bytes())
    }
    pub fn edit(&mut self, owner: HWND, unit: u16) -> bool {
        match unit {
            1 => {
                self.selected = !self.password.bytes().is_empty();
            }
            8 | 127 => {
                if self.selected {
                    self.password.clear()
                } else if let Some(last) = self.password.0.last_mut() {
                    last.zeroize();
                    self.password.0.pop();
                }
                self.invalid = false;
                self.selected = false;
            }
            22 => {
                let mut pasted = Password(Zeroizing::new(Vec::with_capacity(64)));
                if paste(owner, &mut pasted)
                    && (self.selected || pasted.bytes().len() + self.password.bytes().len() <= 64)
                {
                    if self.selected {
                        self.password.clear()
                    }
                    self.password.0.extend_from_slice(pasted.bytes());
                    self.selected = false;
                    self.invalid = false;
                } else {
                    self.invalid = true
                }
            }
            0..=31 => return false,
            _ => {
                if self.selected {
                    self.password.clear()
                }
                self.selected = false;
                self.invalid = !self.password.push(unit);
            }
        }
        true
    }
}

// Read only on an explicit Ctrl+V directed at the focused password field.
fn paste(owner: HWND, into: &mut Password) -> bool {
    // SAFETY: The clipboard stays open and the allocation stays locked while
    // reading the bounded slice. Never alter or free clipboard-owned data.
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return false;
        }
        let ok = GetClipboardData(13).is_ok_and(|handle| {
            let mem = HGLOBAL(handle.0);
            let ptr = GlobalLock(mem).cast::<u16>();
            if ptr.is_null() {
                return false;
            }
            let units = std::slice::from_raw_parts(ptr, (GlobalSize(mem) / 2).min(65));
            let valid = units
                .iter()
                .position(|&v| v == 0)
                .is_some_and(|len| len > 0 && units[..len].iter().all(|&c| into.push(c)));
            let _ = GlobalUnlock(mem);
            valid
        });
        let _ = CloseClipboard();
        ok
    }
}
