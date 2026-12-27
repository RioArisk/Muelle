//! A single native flyout for the three connectivity entry points.
//! A result belongs to one receiver on one bar; navigating or closing drops it.
//! The UI never waits on device I/O. Writes cannot overlap, even across bars.
mod draw;
mod service;
mod wlan;

use super::{Action, Island, IslandAction, MenuBar};
use crate::gfx::Gfx;
use anyhow::Result;
use muelle_shell::launcher;
use service::{Fault, Job, Snapshot};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};
use windows::{
    Devices::Radios::Radio,
    Win32::{
        Foundation::{HWND, POINT},
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{KillTimer, SetTimer},
    },
};

pub(super) const TIMER: usize = 15;
pub(super) const HEIGHT: f32 = 360.;
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    #[default]
    Home,
    Wifi,
    Bluetooth,
    Nearby,
    Sound,
    Display,
}
impl Page {
    fn anchor(self) -> Action {
        match self {
            Self::Wifi => Action::Network,
            Self::Bluetooth => Action::Bluetooth,
            _ => Action::QuickSettings,
        }
    }
    fn parent(self) -> Self {
        if self == Self::Nearby {
            Self::Bluetooth
        } else {
            Self::Home
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Go(Page),
    Refresh,
    Toggle(bool),
    Network(usize),
    Device(usize),
    Output(usize),
    System(&'static str),
    Previous,
    Next,
    Level(i16),
    LevelAt,
}
struct Pending {
    rx: Receiver<(Snapshot, Option<Fault>)>,
    started: Instant,
    writing: bool,
}
#[derive(Default)]
pub(super) struct Center {
    anchor: Option<Action>,
    page: Page,
    state: Snapshot,
    pending: Option<Pending>,
    fault: Option<Fault>,
    pressed: Option<Command>,
    last_switch: Option<(Command, Instant)>,
    capacity: usize,
    offset: usize,
    focus: Option<usize>,
    pub(super) dirty: bool,
}
impl Center {
    pub(super) fn anchor(&self) -> Action {
        self.anchor.unwrap_or(Action::QuickSettings)
    }
    fn stop(&mut self, hwnd: HWND) {
        self.pressed = None;
        if self.pending.take().is_some() {
            // SAFETY: On the owner thread, our dedicated timer ID.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER);
            }
        }
    }
    pub(super) fn close(&mut self, hwnd: HWND) {
        if self.anchor.is_some() {
            self.stop(hwnd);
            *self = Self::default();
        }
    }
    // The first activation is immediate. A very fast second release may
    // arrive after the Windows notification and invert the new state.
    fn accept_switch(&mut self, cmd: Command, now: Instant) -> bool {
        if !matches!(
            cmd,
            Command::Toggle(_) | Command::Network(_) | Command::Device(_)
        ) {
            return true;
        }
        if self.last_switch.is_some_and(|(last, at)| {
            (cmd == last
                || matches!(
                    (last, cmd),
                    (Command::Network(_), Command::Network(_))
                        | (Command::Device(_), Command::Device(_))
                ))
                && now.saturating_duration_since(at) < Duration::from_millis(400)
        }) {
            return false;
        }
        self.last_switch = Some((cmd, now));
        true
    }
    fn writing(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.writing)
    }
    fn busy(&self) -> bool {
        self.pending.is_some()
    }
}
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static WRITING: AtomicBool = AtomicBool::new(false);
struct Permit(bool);
impl Permit {
    fn acquire(write: bool) -> Option<Self> {
        ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 4).then_some(n + 1)
            })
            .ok()?;
        if write && WRITING.swap(true, Ordering::AcqRel) {
            ACTIVE.fetch_sub(1, Ordering::Release);
            return None;
        }
        Some(Self(write))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        if self.0 {
            WRITING.store(false, Ordering::Release);
        }
        ACTIVE.fetch_sub(1, Ordering::Release);
    }
}
impl MenuBar {
    // Treat a click as a press/release pair on the same command. Snapshot
    // replacement invalidates the press even if a new row reuses the index.
    pub fn press_center(&mut self, x: f32, y: f32) {
        self.center.pressed = self
            .island_hits
            .iter()
            .find(|hit| hit.at(x, y))
            .and_then(|hit| match hit.action {
                IslandAction::Center(command) => Some(command),
                _ => None,
            });
    }
    pub(super) fn center_release(&mut self, gfx: &Gfx, cmd: Command, x: f32) -> Result<()> {
        if self.center.pressed.take() != Some(cmd) {
            return Ok(());
        }
        self.center_action(gfx, cmd, x)
    }
    fn center_job(&mut self, job: Job) {
        let hwnd = self.hwnd;
        let point = POINT {
            x: self.bounds.left + (self.bounds.right - self.bounds.left) / 2,
            y: self.bounds.top + 1,
        };
        let c = &mut self.center;
        c.stop(hwnd);
        c.dirty = true;
        c.fault = None;
        c.focus = None;
        let page = c.page;
        let writing = job.writes();
        let Some(permit) = Permit::acquire(writing) else {
            c.fault = Some(Fault::Unavailable);
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        // Arm delivery before dispatch so a timer failure cannot start a write
        // for which the user will never see the result.
        // SAFETY: Alive on this thread. Timer exists only while the job is pending.
        if unsafe { SetTimer(Some(hwnd), TIMER, 80, None) } == 0 {
            c.fault = Some(Fault::Unavailable);
            return;
        }
        c.pending = Some(Pending {
            rx,
            started: Instant::now(),
            writing,
        });
        let spawn = std::thread::Builder::new()
            .name("muelle-control".into())
            .spawn(move || {
                // SAFETY: Private background apartment. Balance only successful initialisation.
                let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                let reply = if ok {
                    service::run(page, job, point)
                } else {
                    (Snapshot::default(), Some(Fault::Unavailable))
                };
                if ok {
                    unsafe { CoUninitialize() };
                }
                drop(permit);
                let _ = tx.send(reply);
            });
        if spawn.is_err() {
            c.stop(hwnd);
            c.fault = Some(Fault::Unavailable);
        }
    }
    fn center_page(&mut self, page: Page) {
        let c = &mut self.center;
        c.page = page;
        c.offset = 0;
        c.state = Snapshot::default();
        self.center_job(Job::Read);
    }
    pub(super) fn center_update(&mut self) {
        if self.panel == Some(Island::Center)
            && self.panel_exit.is_none()
            && !self.center.busy()
            && matches!(
                self.center.page,
                Page::Wifi | Page::Bluetooth | Page::Sound | Page::Home
            )
        {
            self.center_job(Job::Read);
        }
    }
    pub fn center_timer(&mut self, gfx: &Gfx, hwnd: HWND) -> Result<()> {
        if hwnd != self.hwnd {
            if let Some(index) = self.mirrors.iter().position(|m| m.hwnd == hwnd) {
                return self.lend(index, |bar| bar.center_timer(gfx, hwnd));
            }
            return Ok(());
        }
        let c = &mut self.center;
        if self.panel != Some(Island::Center) || self.panel_exit.is_some() {
            c.stop(hwnd);
            return Ok(());
        }
        if let Some(p) = &c.pending {
            match p.rx.try_recv() {
                Ok((mut state, fault)) => {
                    if c.page == Page::Bluetooth
                        && let Some(watch) = &self.accessories
                    {
                        let snapshot = watch.snapshot();
                        for peer in &mut state.peers {
                            if peer.connected == Some(true)
                                && peer.battery.is_none()
                                && let Some(device) = snapshot
                                    .devices
                                    .iter()
                                    .find(|d| !d.conflicting && d.id == peer.container)
                            {
                                peer.battery = device.percent;
                            }
                        }
                    }
                    c.state = state;
                    c.fault = fault;
                }
                Err(TryRecvError::Disconnected) => c.fault = Some(Fault::Unavailable),
                Err(TryRecvError::Empty)
                    if p.started.elapsed()
                        < Duration::from_secs(if p.writing { 35 } else { 12 }) =>
                {
                    return Ok(());
                }
                Err(_) => c.fault = Some(Fault::Timeout),
            }
        } else {
            return Ok(());
        }
        c.stop(hwnd);
        c.dirty = true;
        c.focus = None;
        if c.offset >= c.row_count() {
            c.offset = 0
        }
        self.refresh(gfx)
    }
    pub(crate) fn open_center(&mut self, gfx: &Gfx, page: Page) -> Result<()> {
        if self.holds_notice() {
            return Ok(());
        }
        self.center.anchor = Some(page.anchor());
        self.center_page(page);
        self.open_icon_panel(gfx, Island::Center)?;
        self.focus_music();
        Ok(())
    }
    pub(crate) fn shown_for_controls(&self) -> bool {
        self.shown()
    }
    fn center_settings(&mut self, gfx: &Gfx, target: &str) -> Result<()> {
        let origin = launcher::Origin {
            hwnd: self.hwnd.0 as isize,
            x: self.bounds.left + ((self.panel_span.left + self.panel_span.right) / 2.) as i32,
            y: self.bounds.bottom,
        };
        self.keyboard = None;
        self.dismiss_island(gfx)?;
        if target == "ms-availablenetworks:" {
            launcher::open_network_list_from(origin);
        } else {
            let _ = launcher::open_from(target, origin);
        }
        Ok(())
    }
    pub(super) fn center_action(&mut self, gfx: &Gfx, cmd: Command, x: f32) -> Result<()> {
        if self.panel != Some(Island::Center) {
            return Ok(());
        }

        if self.center.writing() && !matches!(cmd, Command::System(_)) {
            return Ok(());
        }
        if self.center.busy() && !matches!(cmd, Command::Go(_) | Command::System(_)) {
            return Ok(());
        }
        if !self.center.accept_switch(cmd, Instant::now()) {
            return Ok(());
        }
        self.center.dirty = true;
        self.center.focus = None;
        match cmd {
            Command::System(uri) => return self.center_settings(gfx, uri),
            Command::Go(p) => self.center_page(p),
            Command::Refresh => self.center_job(if self.center.page == Page::Wifi {
                Job::Scan
            } else {
                Job::Read
            }),
            Command::Previous | Command::Next => {
                let n = self.center.capacity.max(1);
                self.center.pressed = None;
                self.center.offset = page_offset(
                    self.center.offset,
                    self.center.row_count(),
                    n,
                    cmd == Command::Next,
                );
            }
            Command::Toggle(wifi) => {
                let current = if wifi {
                    self.center.state.wifi
                } else {
                    self.center.state.bluetooth
                };
                let Some(on) = current else {
                    return self.center_settings(
                        gfx,
                        if wifi {
                            "ms-settings:network-wifi"
                        } else {
                            "ms-settings:bluetooth"
                        },
                    );
                };
                // Start access requests only from explicit user input, on the UI apartment.
                match Radio::RequestAccessAsync() {
                    Ok(op) => self.center_job(Job::Radio(wifi, !on, op)),
                    Err(_) => self.center.fault = Some(Fault::Permission),
                }
            }
            Command::Network(i) => {
                if let Some(n) = self.center.state.networks.get(i).cloned() {
                    if !n.connected && !n.can_join() {
                        return self.center_settings(gfx, "ms-availablenetworks:");
                    }
                    self.center_job(Job::Network(n));
                }
            }
            Command::Device(i) => {
                if self.center.page == Page::Nearby {
                    if let Some(peer) = self.center.state.peers.get(i).cloned() {
                        self.center_job(Job::Pair(peer.id));
                    }
                } else {
                    return self.center_settings(gfx, "ms-settings:bluetooth");
                }
            }
            Command::Output(i) => {
                if let Some(d) = self.center.state.outputs.get(i)
                    && !d.default
                {
                    self.center_job(Job::Output(d.id.clone()))
                }
            }
            Command::Level(_) | Command::LevelAt => {
                if let Some(level) = self.center.state.brightness {
                    let v = if let Command::Level(step) = cmd {
                        (i16::from(level.percent) + step).clamp(0, 100) as u8
                    } else {
                        let pad = 30. * self.scale;
                        ((x - self.panel_span.left - pad) * 100.
                            / (self.panel_span.width() - 2. * pad).max(1.))
                        .round()
                        .clamp(0., 100.) as u8
                    };
                    self.center_job(Job::Brightness(level, v))
                }
            }
        }
        self.refresh(gfx)
    }
    pub(super) fn center_key(&mut self, gfx: &Gfx, key: u16, repeated: bool) -> Result<()> {
        if key == 0x1b {
            return self.dismiss_island(gfx);
        }
        if key == 8 && self.center.page != Page::Home {
            return self.center_action(gfx, Command::Go(self.center.page.parent()), 0.);
        }
        let hits: Vec<_> = self
            .island_hits
            .iter()
            .filter(|hit| hit.bounds.1 >= self.scale * super::HEIGHT)
            .copied()
            .collect();
        if hits.is_empty() {
            return Ok(());
        }
        let i = self.center.focus.filter(|&i| i < hits.len());
        match key {
            9 | 40 | 38 => {
                self.center.focus = Some(if key == 38 {
                    i.unwrap_or(0).checked_sub(1).unwrap_or(hits.len() - 1)
                } else {
                    i.map_or(0, |v| (v + 1) % hits.len())
                });
                self.center.dirty = true;
                self.refresh(gfx)?;
            }
            37 | 39 if self.center.page == Page::Display => {
                return self.center_action(gfx, Command::Level(if key == 37 { -5 } else { 5 }), 0.);
            }
            37 | 39 if self.center.page == Page::Home => {
                if let Some(v) = self.status.volume
                    && let Some(audio) = &mut self.audio
                {
                    let step = if key == 37 { -2 } else { 2 };
                    let _ = audio.set_percent((i16::from(v.percent) + step).clamp(0, 100) as u8);
                }
            }
            13 | 32 if !repeated => {
                if let Some(i) = i {
                    let hit = hits[i];
                    if let IslandAction::Center(cmd) = hit.action {
                        if cmd != Command::LevelAt {
                            return self.center_action(gfx, cmd, 0.);
                        }
                    } else if !matches!(hit.action, IslandAction::Volume(_)) {
                        let (l, t, r, b) = hit.bounds;
                        self.click(gfx, (l + r) / 2., (t + b) / 2.)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}
impl Center {
    pub(super) fn paged(&self) -> bool {
        self.row_count() > self.capacity.max(1)
    }
    fn row_count(&self) -> usize {
        match self.page {
            Page::Wifi => self.state.networks.len(),
            Page::Bluetooth | Page::Nearby => self.state.peers.len(),
            Page::Sound => self.state.outputs.len(),
            _ => 0,
        }
    }
}
fn page_offset(current: usize, len: usize, capacity: usize, next: bool) -> usize {
    if !next {
        current.saturating_sub(capacity)
    } else if current.saturating_add(capacity) < len {
        current + capacity
    } else {
        current
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paging_keeps_last_row_and_never_wraps() {
        assert_eq!(page_offset(0, 6, 6, true), 0);
        assert_eq!(page_offset(0, 7, 6, true), 6);
        assert_eq!(page_offset(6, 7, 6, true), 6);
        assert_eq!(page_offset(0, 7, 6, false), 0);
    }
    #[test]
    fn first_click_is_immediate_even_when_disabling() {
        let mut c = Center::default();
        let t = Instant::now();
        for wifi in [true, false] {
            let toggle = Command::Toggle(wifi);
            assert!(c.accept_switch(toggle, t));
            assert!(!c.accept_switch(toggle, t + Duration::from_millis(135)));
            assert!(c.accept_switch(toggle, t + Duration::from_secs(1)));
        }
        assert!(c.accept_switch(Command::Network(3), t));
        assert!(!c.accept_switch(Command::Network(0), t + Duration::from_millis(150)));
        assert!(c.accept_switch(Command::Go(Page::Home), t));
    }
    #[test]
    fn only_one_outstanding_hardware_write() {
        let p = Permit::acquire(true);
        assert!(p.is_some());
        assert!(Permit::acquire(true).is_none());
        drop(p);
        assert!(Permit::acquire(true).is_some());
    }
}

#[cfg(test)]
mod native {
    use super::*;
    use crate::{
        media::Track,
        menubar::{MenuBarWidgets, Volume},
    };
    use anyhow::Context;
    use muelle_config::Language;
    use windows::Win32::{
        Foundation::RECT,
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };
    #[test]
    #[ignore = "Windows Composition. Hidden bar and synthetic devices only"]
    fn native_center_layout_and_input() -> Result<()> {
        // SAFETY: The dispatcher and every UI object are created and dropped on this thread.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let mut bar = MenuBar::create(&gfx, false, true, MenuBarWidgets::default())?;
        bar.set_visible(false)?;
        bar.audio = None;
        bar.bluetooth = None;
        bar.status.volume = Some(Volume {
            muted: false,
            level: 2,
            percent: 40,
        });
        let mut look = bar.look.clone().context("initial look")?;
        look.screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        look.track = Some(Track::test_fixture());
        look.status.volume = bar.status.volume;
        look.status.bluetooth_on = true;
        look.panel = Some(Island::Center);
        for (scale, light, language) in [
            (1., false, Language::Zh),
            (1.25, true, Language::Zh),
            (1.5, false, Language::En),
            (2., true, Language::Zh),
        ] {
            look.scale = scale;
            look.light = light;
            look.language = language;
            for page in [
                Page::Home,
                Page::Wifi,
                Page::Bluetooth,
                Page::Nearby,
                Page::Sound,
                Page::Display,
            ] {
                bar.panel = look.panel;
                let c = &mut bar.center;
                c.anchor = Some(page.anchor());
                c.page = page;
                c.state = Snapshot::default();
                c.fault = None;
                c.state.wifi = Some(true);
                c.state.bluetooth = Some(true);
                c.state.brightness = Some(service::sample_level());
                for i in 0..9 {
                    c.state.networks.push(wlan::fixture(i == 0));
                    c.state.peers.push(service::Peer {
                        container: String::new(),
                        name: "Device\n测试".into(),
                        id: i.to_string(),
                        battery: Some(90),
                        connected: Some(i == 0),
                    });
                    c.state.outputs.push(muelle_shell::audio_devices::Device {
                        name: "Audio".into(),
                        id: i.to_string(),
                        default: i == 1,
                    });
                }
                c.focus = Some(0);
                c.dirty = true;
                bar.apply_look(&gfx, look.clone())?;
                assert_eq!(bar.panel, Some(Island::Center));
                let controls: Vec<_> = bar
                    .island_hits
                    .iter()
                    .filter_map(|hit| match hit.action {
                        IslandAction::Center(command) => Some((command, hit.bounds)),
                        _ => None,
                    })
                    .collect();
                assert!(!controls.is_empty(), "{page:?}");
                let top = scale * (super::super::HEIGHT + super::super::PANEL_GAP);
                for (cmd, (l, t, r, b)) in &controls {
                    assert!(
                        *l >= bar.panel_span.left - 1.
                            && *r <= bar.panel_span.right + 1.
                            && *t >= top - 2.
                            && *b <= top + scale * HEIGHT + 2.,
                        "outside {page:?} {cmd:?}"
                    );
                }
                let has = |cmd| controls.iter().any(|(v, _)| *v == cmd);
                match page {
                    Page::Home => {
                        assert!(has(Command::Toggle(true)) && has(Command::Toggle(false)));
                        assert!(has(Command::Go(Page::Wifi)) && has(Command::Go(Page::Bluetooth)));
                        assert!(
                            bar.island_hits
                                .iter()
                                .any(|h| matches!(h.action, IslandAction::Volume(_)))
                        );
                        assert!(
                            bar.island_hits
                                .iter()
                                .any(|h| matches!(h.action, IslandAction::Media(_)))
                        );
                    }
                    Page::Wifi => {
                        assert!(has(Command::Network(0)) && has(Command::Next));
                        let (_, (l, t, r, b)) = *controls
                            .iter()
                            .find(|v| v.0 == Command::Network(0))
                            .context("network row")?;
                        bar.press_center((l + r) / 2., (t + b) / 2.);
                        assert_eq!(bar.center.pressed, Some(Command::Network(0)));
                        bar.center.stop(bar.hwnd);
                        assert!(bar.center.pressed.is_none());
                        bar.center.state.networks.clear();
                        bar.center.fault = Some(Fault::Location);
                        bar.center.dirty = true;
                        bar.apply_look(&gfx, look.clone())?;
                        assert!(bar.island_hits.iter().any(|h| matches!(
                            h.action,
                            IslandAction::Center(Command::System("ms-settings:privacy-location"))
                        )));
                        assert!(!bar.island_hits.iter().any(|h| matches!(
                            h.action,
                            IslandAction::Center(Command::Network(_))
                        )));
                    }
                    Page::Bluetooth => assert!(has(Command::Go(Page::Nearby))),
                    Page::Nearby => assert!(has(Command::Device(0))),
                    Page::Sound => assert!(has(Command::Output(0))),
                    Page::Display => assert!(has(Command::LevelAt)),
                }
            }
        }
        look.panel = None;
        bar.apply_look(&gfx, look)?;
        assert!(
            bar.center.anchor.is_none()
                && bar.center.pending.is_none()
                && bar.center.state.peers.is_empty()
        );
        Ok(())
    }
}
