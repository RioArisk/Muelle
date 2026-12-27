//! Windows Composition controls. All layout and hit testing use the same DIP
//! rectangles. Only text, glyphs and artwork are rasterised at monitor scale.
use super::{Center, Command as C, Page, service::Fault};
use crate::menubar::{
    IslandAction, IslandHit, Look, MenuBar, glyph,
    island::IslandGeometry,
    paint::{add_rounded_box, add_visual, rgba},
};
use crate::{
    gfx::{Gfx, Ink},
    media::Control,
};
use anyhow::Result;
use muelle_config::Language;
use windows::{
    UI::{Color, Composition::VisualCollection},
    core::Interface,
};

const WIFI: char = '\u{e701}';
const BACK: char = '\u{e76b}';
const MORE: char = '\u{e76c}';
const REFRESH: char = '\u{e72c}';
const SUN: char = '\u{e706}';
const CHECK: char = '\u{e73e}';
const LOCK: char = '\u{e72e}';
const NOTE: char = '\u{e8d6}';
const COLOR: char = '\u{e790}';
const PLAY: char = '\u{e768}';
const PAUSE: char = '\u{e769}';
const PREV: char = '\u{e892}';
const NEXT: char = '\u{e893}';
fn blue() -> Color {
    rgba(0, 122, 255, 255)
}

// Device names, SSIDs and metadata are untrusted. Keep them on one line,
// strip direction overrides, and cap work before laying out the string.
fn clean(s: &str) -> String {
    s.chars().take(192).filter(|c|!c.is_control()&&!matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{2028}'|'\u{2029}')).collect()
}
struct Canvas<'a> {
    gfx: &'a Gfx,
    layers: &'a VisualCollection,
    g: IslandGeometry,
    w: f32,
    h: f32,
    zh: bool,
    hits: Vec<IslandHit>,
}
impl Canvas<'_> {
    fn tr(&self, a: &'static str, b: &'static str) -> &'static str {
        if self.zh { a } else { b }
    }
    fn px(&self, x: f32) -> f32 {
        self.g.px(x)
    }
    fn rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Color) -> Result<()> {
        if w <= 0. || h <= 0. {
            return Ok(());
        }
        add_rounded_box(
            &self.gfx.compositor,
            self.layers,
            self.px(x),
            self.px(y),
            self.px(w),
            self.px(h),
            self.px(r.min(w / 2.).min(h / 2.)),
            fill,
            None,
        )
    }
    fn card(&self, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
        let bg = if self.g.light {
            rgba(255, 255, 255, 142)
        } else {
            rgba(255, 255, 255, 23)
        };
        add_rounded_box(
            &self.gfx.compositor,
            self.layers,
            self.px(x),
            self.px(y),
            self.px(w),
            self.px(h),
            self.px(16.),
            bg,
            Some(self.g.border()),
        )
    }
    #[allow(clippy::too_many_arguments)] // shared geometry and text parameters for Composition
    fn text(
        &self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        size: f32,
        bold: bool,
        alpha: f32,
    ) -> Result<()> {
        let s = clean(s);
        if s.trim().is_empty() || w < 4. {
            return Ok(());
        }
        let t =
            self.gfx
                .text_brush_fitted(&s, self.g.scale, size, bold, self.g.ink(), self.px(w))?;
        add_visual(
            &self.gfx.compositor,
            self.layers,
            &t.brush.cast()?,
            self.px(x),
            self.px(y) - (t.height / 2.).round(),
            t.width,
            t.height,
        )?
        .SetOpacity(alpha)?;
        Ok(())
    }
    fn icon(&self, c: char, x: f32, y: f32, lit: bool, opacity: f32) -> Result<()> {
        let ink = if lit { Ink::Light } else { self.g.ink() };
        let b = if c == WIFI {
            self.gfx.wifi_brush(4, true, self.g.scale, ink)?
        } else {
            self.gfx.glyph_brush(&[(c, 1.)], self.g.scale, ink)?
        };
        add_visual(
            &self.gfx.compositor,
            self.layers,
            &b.brush.cast()?,
            self.px(x) - (b.width / 2.).round(),
            self.px(y) - (b.height / 2.).round(),
            b.width,
            b.height,
        )?
        .SetOpacity(opacity)?;
        Ok(())
    }
    fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, cmd: C) {
        self.hits.push(self.g.hit(
            self.px(x),
            self.px(y),
            self.px(w),
            self.px(h),
            IslandAction::Center(cmd),
        ));
    }
    fn radio(&mut self, c: &Center, wifi: bool, y: f32, right: f32, connected: bool) -> Result<()> {
        let enabled = if wifi {
            c.state.wifi
        } else {
            c.state.bluetooth
        };
        let on = enabled == Some(true);
        self.rect(
            23.,
            y - 17.,
            34.,
            34.,
            17.,
            if on { blue() } else { self.g.control_fill() },
        )?;
        self.icon(if wifi { WIFI } else { glyph::BLUETOOTH }, 40., y, on, 1.)?;
        self.hit(15., y - 23., 47., 46., C::Toggle(wifi));
        let name = if wifi {
            "Wi-Fi"
        } else {
            self.tr("蓝牙", "Bluetooth")
        };
        let status = match enabled {
            Some(true) if connected => self.tr("已连接", "Connected"),
            Some(true) => self.tr("已打开", "On"),
            Some(false) => self.tr("已关闭", "Off"),
            None if c.busy() => self.tr("读取中…", "Checking…"),
            None => self.tr("在设置中查看", "Open settings"),
        };
        self.text(name, 67., y - 9., right - 94., 14., true, 1.)?;
        self.text(status, 67., y + 10., right - 94., 12., false, 0.73)?;
        self.icon(MORE, right - 18., y, false, 0.65)?;
        self.hit(
            62.,
            y - 23.,
            right - 62.,
            46.,
            C::Go(if wifi { Page::Wifi } else { Page::Bluetooth }),
        );
        Ok(())
    }
    fn home(&mut self, c: &Center, look: &Look) -> Result<Option<f32>> {
        let w = self.w;
        let right = w - 122.;
        self.card(12., 12., right - 12., 112.)?;
        self.radio(
            c,
            true,
            42.,
            right,
            matches!(
                look.status.network,
                muelle_shell::status::Network::Wifi { .. }
            ),
        )?;
        self.radio(c, false, 94., right, false)?;
        self.card(right + 9., 12., 101., 112.)?;
        self.rect(right + 21., 24., 34., 34., 17., self.g.control_fill())?;
        self.icon(COLOR, right + 38., 41., false, 1.)?;
        self.icon(MORE, w - 30., 41., false, 0.65)?;
        self.text(
            self.tr("外观", "Appearance"),
            right + 21.,
            82.,
            82.,
            13.,
            true,
            1.,
        )?;
        self.text(
            self.tr("颜色设置", "Colors"),
            right + 21.,
            103.,
            82.,
            12.,
            false,
            0.73,
        )?;
        self.hit(right + 9., 12., 101., 112., C::System("ms-settings:colors"));
        if self.h < 179. {
            return Ok(None);
        }
        self.card(12., 133., w - 24., 46.)?;
        self.icon(SUN, 40., 156., false, 1.)?;
        self.text(
            self.tr("显示器亮度", "Display brightness"),
            65.,
            156.,
            w - 115.,
            14.,
            true,
            1.,
        )?;
        self.icon(MORE, w - 33., 156., false, 0.7)?;
        self.hit(12., 133., w - 24., 46., C::Go(Page::Display));
        if self.h < 254. {
            return Ok(None);
        }
        self.card(12., 188., w - 24., 66.)?;
        self.text(self.tr("声音", "Sound"), 26., 206., 100., 14., true, 1.)?;
        self.text(
            self.tr("输出设备", "Output"),
            w - 103.,
            206.,
            62.,
            12.,
            false,
            0.78,
        )?;
        self.icon(MORE, w - 33., 206., false, 0.7)?;
        self.hit(12., 188., w - 24., 32., C::Go(Page::Sound));
        if look.status.volume.is_none() {
            self.text(
                self.tr("音量不可用", "Volume unavailable"),
                27.,
                234.,
                w - 54.,
                12.,
                false,
                0.75,
            )?
        }
        if self.h >= 331. {
            self.card(12., 263., w - 24., 62.)?;
            if let Some(art) = look.track.as_ref().and_then(|t| t.artwork.as_ref()) {
                let side = self.px(40.);
                if let Ok(brush) = self.gfx.icon_brush(art, side as u32) {
                    add_visual(
                        &self.gfx.compositor,
                        self.layers,
                        &brush.cast()?,
                        self.px(24.),
                        self.px(274.),
                        side,
                        side,
                    )?;
                }
            } else {
                self.rect(24., 274., 40., 40., 10., self.g.control_fill())?;
                self.icon(NOTE, 44., 294., false, 0.85)?;
            }
            if let Some(t) = &look.track {
                self.text(&t.title, 75., 285., w - 205., 13., true, 1.)?;
                self.text(&t.artist, 75., 304., w - 205., 12., false, 0.74)?;
                for (i, (control, symbol, enabled)) in [
                    (Control::Previous, PREV, t.previous),
                    (
                        Control::PlayPause,
                        if t.playing { PAUSE } else { PLAY },
                        t.toggle,
                    ),
                    (Control::Next, NEXT, t.next),
                ]
                .into_iter()
                .enumerate()
                {
                    let x = w - 107. + i as f32 * 35.;
                    self.icon(symbol, x, 294., false, if enabled { 1. } else { 0.32 })?;
                    if enabled {
                        self.hits.push(self.g.hit(
                            self.px(x - 17.),
                            self.px(273.),
                            self.px(34.),
                            self.px(42.),
                            IslandAction::Media(control),
                        ))
                    }
                }
            } else {
                self.text(
                    self.tr("未在播放", "Not playing"),
                    76.,
                    294.,
                    w - 110.,
                    13.,
                    true,
                    0.74,
                )?;
            }
        }
        if self.h >= 355. {
            self.text(self.message(c), 20., 342., w - 135., 12., false, 0.83)?;
            self.text(
                self.tr("系统设置…", "Settings…"),
                w - 99.,
                342.,
                85.,
                12.,
                true,
                0.82,
            )?;
            self.hit(w - 113., 329., 101., 27., C::System("ms-settings:"));
        }
        Ok(Some(234.))
    }
    fn message(&self, c: &Center) -> &'static str {
        if c.writing() {
            return self.tr("正在应用…", "Applying…");
        }
        if c.busy() {
            return self.tr("正在读取…", "Checking…");
        }
        match c.fault {
            Some(Fault::Location) => self.tr("需要位置权限", "Allow location access"),
            Some(Fault::Permission) => self.tr("系统未授权", "Access denied"),
            Some(Fault::Changed) => self.tr("状态已变化，请刷新", "Changed. Refresh"),
            Some(Fault::Timeout) => self.tr("超时，请刷新", "Timed out. Refresh"),
            Some(Fault::Unsupported) => self.tr("请使用系统设置", "Use system settings"),
            Some(Fault::Unavailable) => self.tr("暂时不可用", "Unavailable"),
            Some(Fault::Rejected) => self.tr("操作未完成", "Action failed"),
            None => "",
        }
    }
    fn detail(&mut self, c: &Center) -> Result<usize> {
        let (w, h) = (self.w, self.h);
        let (title, settings) = match c.page {
            Page::Wifi => ("Wi-Fi", "ms-settings:network-wifi"),
            Page::Bluetooth => (self.tr("蓝牙", "Bluetooth"), "ms-settings:bluetooth"),
            Page::Nearby => (
                self.tr("附近的设备", "Nearby devices"),
                "ms-settings:bluetooth",
            ),
            Page::Sound => (self.tr("声音输出", "Sound output"), "ms-settings:sound"),
            Page::Display => (
                self.tr("显示器亮度", "Display brightness"),
                "ms-settings:display",
            ),
            _ => return Ok(1),
        };
        self.icon(BACK, 29., 29., false, 1.)?;
        self.hit(9., 9., 40., 40., C::Go(c.page.parent()));
        self.text(title, 52., 29., w - 157., 16., true, 1.)?;
        let radio = matches!(c.page, Page::Wifi | Page::Bluetooth);
        let wifi = c.page == Page::Wifi;
        let enabled = if wifi {
            c.state.wifi
        } else {
            c.state.bluetooth
        };
        let x = if radio { w - 80. } else { w - 32. };
        self.icon(REFRESH, x, 29., false, if c.busy() { 0.3 } else { 0.9 })?;
        self.hit(x - 18., 10., 36., 38., C::Refresh);
        if radio {
            let on = enabled == Some(true);
            if enabled.is_some() {
                self.rect(
                    w - 55.,
                    17.,
                    40.,
                    24.,
                    12.,
                    if on { blue() } else { self.g.control_fill() },
                )?;
                self.rect(
                    w - if on { 37. } else { 53. },
                    19.,
                    20.,
                    20.,
                    10.,
                    rgba(255, 255, 255, 255),
                )?;
            } else {
                self.icon(MORE, w - 34., 29., false, 0.65)?;
            }
            self.hit(w - 59., 9., 49., 40., C::Toggle(wifi));
        }
        if h < 145. {
            return Ok(1);
        }
        let footer = h - 23.;
        let line = h - 60.;
        let location = c.fault == Some(Fault::Location);
        let system = if location {
            self.tr("位置权限设置…", "Location privacy…")
        } else {
            self.tr("系统设置…", "Settings…")
        };
        self.text(system, 21., footer, w - 114., 13., true, 0.9)?;
        self.hit(
            11.,
            footer - 18.,
            w - 105.,
            36.,
            C::System(if location {
                "ms-settings:privacy-location"
            } else {
                settings
            }),
        );
        let capacity = (((line - 67.) / 38.).floor() as usize).clamp(1, 6);
        if c.row_count() > capacity {
            for (prev, x) in [(true, w - 73.), (false, w - 33.)] {
                let active = if prev {
                    c.offset > 0
                } else {
                    c.offset + capacity < c.row_count()
                };
                self.icon(
                    if prev { BACK } else { MORE },
                    x,
                    footer,
                    false,
                    if active { 1. } else { 0.3 },
                )?;
                if active {
                    self.hit(
                        x - 18.,
                        footer - 18.,
                        36.,
                        36.,
                        if prev { C::Previous } else { C::Next },
                    );
                }
            }
        }
        let mut message = self.message(c);
        if message.is_empty() {
            message = match c.page {
                Page::Wifi if c.state.networks.iter().any(|n| n.connected) => self.tr(
                    "点按已连接的网络即可断开",
                    "Click the active network to disconnect",
                ),
                Page::Nearby => self.tr("选择设备后由 Windows 配对", "Choose a device to pair"),
                Page::Bluetooth => self.tr("我的设备", "My devices"),
                Page::Sound => self.tr("选择默认输出设备", "Choose the default output"),
                _ => "",
            }
        }
        self.text(
            message,
            21.,
            line,
            if c.page == Page::Bluetooth {
                w - 160.
            } else {
                w - 39.
            },
            12.,
            false,
            0.78,
        )?;
        if c.page == Page::Bluetooth && enabled != Some(false) {
            self.text(
                self.tr("添加设备  ›", "Add device  ›"),
                w - 115.,
                line,
                104.,
                13.,
                true,
                1.,
            )?;
            self.hit(w - 123., line - 15., 111., 30., C::Go(Page::Nearby));
        }
        if c.page == Page::Display {
            if let Some(level) = c.state.brightness {
                let y = (line + 50.) / 2.;
                self.card(12., y - 49., w - 24., 98.)?;
                self.icon(SUN, 40., y - 19., false, 1.)?;
                self.text(
                    &format!("{}%", level.percent),
                    59.,
                    y - 19.,
                    80.,
                    16.,
                    true,
                    1.,
                )?;
                for (x, label, step) in [(w - 93., "−", -5), (w - 50., "+", 5)] {
                    self.text(label, x, y - 19., 30., 19., true, 1.)?;
                    self.hit(x - 10., y - 37., 36., 36., C::Level(step));
                }
                let fill = (w - 60.) * f32::from(level.percent) / 100.;
                self.rect(30., y + 13., w - 60., 12., 6., self.g.control_fill())?;
                self.rect(30., y + 13., fill, 12., 6., blue())?;
                self.rect(19. + fill, y + 8., 22., 22., 11., rgba(255, 255, 255, 255))?;
                self.hit(19., y + 2., w - 38., 36., C::LevelAt);
            } else if !c.busy() {
                self.text(
                    self.tr(
                        "此显示器无法通过 DDC/CI 调节",
                        "DDC/CI brightness unavailable",
                    ),
                    28.,
                    line / 2. + 20.,
                    w - 56.,
                    14.,
                    true,
                    0.84,
                )?;
            }
            return Ok(1);
        }
        if c.row_count() == 0 {
            if !c.busy() {
                let empty = if radio && enabled == Some(false) {
                    self.tr("开关已关闭", "Turn on to view devices")
                } else if location {
                    self.tr(
                        "允许 Windows 访问位置后可查看网络",
                        "Enable location access to list networks",
                    )
                } else if c.fault.is_some() {
                    self.tr("请刷新或打开系统设置", "Refresh or open Settings")
                } else if wifi {
                    self.tr("没有可用网络，点按刷新扫描", "No networks. Refresh to scan")
                } else {
                    self.tr("未找到设备", "No devices found")
                };
                self.text(empty, 25., line / 2. + 20., w - 50., 13., true, 0.84)?;
            }
            return Ok(capacity);
        }
        let count = capacity.min(c.row_count().saturating_sub(c.offset));
        self.card(12., 55., w - 24., 38. * count as f32 + 4.)?;
        for j in 0..count {
            let i = c.offset + j;
            let y = 76. + 38. * j as f32;
            let (name, selected, info, cmd) = match c.page {
                Page::Wifi => {
                    let n = &c.state.networks[i];
                    let label = if n.connected {
                        self.tr("已连接", "Connected")
                    } else if n.can_join() {
                        self.tr("已保存", "Saved")
                    } else {
                        self.tr("系统连接", "Windows")
                    };
                    if n.secured {
                        self.icon(LOCK, w - 116., y, false, 0.64)?;
                    }
                    let b = self.gfx.wifi_brush(
                        (n.signal / 25 + 1).min(4),
                        true,
                        self.g.scale,
                        self.g.ink(),
                    )?;
                    add_visual(
                        &self.gfx.compositor,
                        self.layers,
                        &b.brush.cast()?,
                        self.px(34.) - b.width / 2.,
                        self.px(y) - b.height / 2.,
                        b.width,
                        b.height,
                    )?;
                    (
                        n.ssid.as_str(),
                        n.connected,
                        label.to_owned(),
                        C::Network(i),
                    )
                }
                Page::Bluetooth | Page::Nearby => {
                    let p = &c.state.peers[i];
                    self.icon(glyph::BLUETOOTH, 34., y, false, 0.86)?;
                    let status = if c.page == Page::Nearby {
                        self.tr("配对", "Pair").to_owned()
                    } else if p.connected == Some(true) {
                        p.battery.map_or_else(
                            || self.tr("已连接", "Connected").to_owned(),
                            |v| format!("{}%", v),
                        )
                    } else {
                        self.tr("已配对", "Paired").to_owned()
                    };
                    (
                        p.name.as_str(),
                        p.connected == Some(true),
                        status,
                        C::Device(i),
                    )
                }
                Page::Sound => {
                    let d = &c.state.outputs[i];
                    self.icon(glyph::VOLUME[3], 34., y, false, 0.85)?;
                    (d.name.as_str(), d.default, String::new(), C::Output(i))
                }
                _ => unreachable!(),
            };
            if selected {
                self.rect(15., y - 18., w - 30., 36., 12., rgba(0, 125, 255, 46))?;
            }
            self.text(
                name,
                52.,
                y,
                w - if wifi {
                    183.
                } else if info.is_empty() {
                    109.
                } else {
                    159.
                },
                13.,
                selected,
                1.,
            )?;
            self.text(&info, w - 102., y, 61., 11., false, 0.77)?;
            if selected {
                self.icon(CHECK, w - 31., y, false, 1.)?;
            } else if matches!(c.page, Page::Bluetooth | Page::Nearby) {
                self.icon(MORE, w - 31., y, false, 0.6)?;
            }
            self.hit(14., y - 19., w - 28., 38., cmd);
        }
        Ok(capacity)
    }
}

impl MenuBar {
    pub(in crate::menubar) fn draw_center(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        g: IslandGeometry,
        look: &Look,
    ) -> Result<()> {
        let mut canvas = Canvas {
            gfx,
            layers,
            g,
            w: g.width / g.scale,
            h: look.panel_height(),
            zh: matches!(look.language, Language::Zh | Language::ZhTw),
            hits: Vec::new(),
        };
        let volume = if self.center.page == Page::Home {
            canvas.home(&self.center, look)?
        } else {
            self.center.capacity = canvas.detail(&self.center)?;
            None
        };
        self.island_hits.extend(canvas.hits);
        if let Some(y) = volume {
            self.draw_volume_control(gfx, layers, g, Some(y))?;
        }
        if let Some(i) = self.center.focus
            && let Some(hit) = self
                .island_hits
                .iter()
                .filter(|hit| hit.bounds.1 >= g.scale * super::super::HEIGHT)
                .nth(i)
        {
            let (l, t, r, b) = hit.bounds;
            add_rounded_box(
                &gfx.compositor,
                layers,
                l - g.left,
                t - g.top,
                r - l,
                b - t,
                g.px(10.),
                rgba(0, 122, 255, 23),
                Some(blue()),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_are_single_line_and_bounded() {
        assert_eq!(clean("A\0\nB\u{202e}C"), "ABC");
        assert_eq!(clean(&"测".repeat(400)).chars().count(), 192);
    }
}
