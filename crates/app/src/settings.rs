use std::f32::consts::TAU;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cmnd_core::CellStyle;
use gpui::{
    canvas, div, img, point, prelude::*, px, rgb, rgba, App, FocusHandle, FontWeight, Hsla,
    LineCap, LineJoin, PathBuilder, PathStyle, RenderImage, StrokeOptions, Window,
};

use crate::updates::UpdateInfo;

pub const FOOTER_HEIGHT: f32 = 30.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const LICENSE: &str = env!("CARGO_PKG_LICENSE");
pub const FEEDBACK_URL: &str = "https://github.com/xopenbeta/CMND/issues";
const AUTHOR_URL: &str = "https://github.com/xopenbeta";
const TIDEREADER_URL: &str = "https://tidereader.com";
const ENVIS_URL: &str = "https://github.com/xopenbeta/envis-app";
const MARCDOWN_URL: &str = "https://github.com/xopenbeta/marc-down";
const DAJI_URL: &str = "https://github.com/xopenbeta/daji-app";
const DISCORD_URL: &str = "https://discord.gg/XKchdy9vh8";
const QQ_CONTACT: &str = "1128547865";
const INTERVALS: [u64; 4] = [1, 2, 5, 10];
const BORDER: u32 = 0xe4e7ec;
const MUTED: u32 = 0x606974;
const ACCENT: u32 = 0x214f99;
const SELECTED: u32 = 0xeaf2ff;

// Palette for the settings sheet.
const SETTINGS_TEXT: u32 = 0x1d1d1f;
const SETTINGS_SUBTEXT: u32 = 0x6e6e73;
const SETTINGS_BG: u32 = 0xf5f5f7;
const SETTINGS_HEADER: u32 = 0xf2f2f5;
const SETTINGS_SIDEBAR: u32 = 0xe9e9ed;
const SETTINGS_GROUP: u32 = 0xffffff;
const SETTINGS_GROUP_BORDER: u32 = 0xe3e3e8;
const SETTINGS_SEPARATOR: u32 = 0xececf0;
const SETTINGS_BLUE: u32 = 0x0a84ff;
const SETTINGS_SWITCH_OFF: u32 = 0xd1d1d6;
const SETTINGS_SEGMENT: u32 = 0xe3e3e8;

type Dispatch = Rc<dyn Fn(Action, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Cells,
    Cards,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Basic,
    About,
}

#[derive(Clone, Copy)]
pub enum Action {
    Open,
    Close,
    Show(Page),
    Set(Area, u64),
    SetStyle(CellStyle),
    SetGrayCells(bool),
    SetScaleToUsage(bool),
    SetGrayBackground(bool),
    SetKillEntireApp(bool),
    Feedback,
    OpenUpdate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    cells: u64,
    cards: u64,
    style: CellStyle,
    gray_cells: bool,
    scale_to_usage: bool,
    gray_background: bool,
    kill_entire_app: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            cells: 5,
            cards: 1,
            style: CellStyle::Default,
            gray_cells: false,
            scale_to_usage: false,
            gray_background: cfg!(target_os = "windows"),
            kill_entire_app: false,
        }
    }
}

impl Preferences {
    pub fn path() -> Option<PathBuf> {
        let config_dir = if cfg!(target_os = "macos") {
            std::env::home_dir()?.join("Library/Application Support")
        } else if cfg!(target_os = "windows") {
            PathBuf::from(std::env::var_os("APPDATA")?)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| std::env::home_dir().map(|home| home.join(".config")))?
        };
        Some(config_dir.join("CMND").join("settings.conf"))
    }

    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(contents) => Self::parse(&contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                log::warn!("Could not read CMND settings: {error}");
                Self::default()
            }
        }
    }

    fn parse(contents: &str) -> Self {
        let mut prefs = Self::default();
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "cells" => {
                    if let Ok(seconds) = value.parse() {
                        prefs.set(Area::Cells, seconds);
                    }
                }
                "cards" => {
                    if let Ok(seconds) = value.parse() {
                        prefs.set(Area::Cards, seconds);
                    }
                }
                "style" => {
                    let style = match value {
                        "default" => CellStyle::Default,
                        "cells" => CellStyle::Cells,
                        _ => continue,
                    };
                    prefs.style = style;
                }
                "gray_cells" => {
                    let value = match value {
                        "true" => true,
                        "false" => false,
                        _ => continue,
                    };
                    prefs.gray_cells = value;
                }
                "scale_to_usage" => {
                    let value = match value {
                        "true" => true,
                        "false" => false,
                        _ => continue,
                    };
                    prefs.scale_to_usage = value;
                }
                "gray_background" => {
                    let value = match value {
                        "true" => true,
                        "false" => false,
                        _ => continue,
                    };
                    prefs.gray_background = value;
                }
                "kill_entire_app" => {
                    let value = match value {
                        "true" => true,
                        "false" => false,
                        _ => continue,
                    };
                    prefs.kill_entire_app = value;
                }
                _ => {}
            }
        }
        prefs
    }

    pub fn save(self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().expect("settings path has a parent"))?;
        let pending = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)?;
        let style = match self.style {
            CellStyle::Default => "default",
            CellStyle::Cells => "cells",
        };
        let result = writeln!(
            file,
            "cells={}\ncards={}\nstyle={}\ngray_cells={}\nscale_to_usage={}\ngray_background={}\nkill_entire_app={}",
            self.cells,
            self.cards,
            style,
            self.gray_cells,
            self.scale_to_usage,
            self.gray_background,
            self.kill_entire_app
        );
        drop(file);
        let result = result.and_then(|_| fs::rename(&pending, path));
        if result.is_err() {
            let _ = fs::remove_file(&pending);
        }
        result
    }

    pub fn interval(self, area: Area) -> Duration {
        Duration::from_secs(match area {
            Area::Cells => self.cells,
            Area::Cards => self.cards,
        })
    }

    pub fn set(&mut self, area: Area, seconds: u64) -> bool {
        let value = match area {
            Area::Cells => &mut self.cells,
            Area::Cards => &mut self.cards,
        };
        if !INTERVALS.contains(&seconds) || *value == seconds {
            return false;
        }
        *value = seconds;
        true
    }

    pub fn cell_style(self) -> CellStyle {
        self.style
    }

    pub fn set_style(&mut self, style: CellStyle) -> bool {
        if self.style == style {
            return false;
        }
        self.style = style;
        true
    }

    pub fn gray_cells(self) -> bool {
        self.gray_cells
    }

    pub fn set_gray_cells(&mut self, gray: bool) -> bool {
        if self.gray_cells == gray {
            return false;
        }
        self.gray_cells = gray;
        true
    }

    pub fn scale_to_usage(self) -> bool {
        self.scale_to_usage
    }

    pub fn set_scale_to_usage(&mut self, scale: bool) -> bool {
        if self.scale_to_usage == scale {
            return false;
        }
        self.scale_to_usage = scale;
        true
    }

    pub fn gray_background(self) -> bool {
        self.gray_background
    }

    pub fn set_gray_background(&mut self, gray: bool) -> bool {
        if self.gray_background == gray {
            return false;
        }
        self.gray_background = gray;
        true
    }

    pub fn kill_entire_app(self) -> bool {
        self.kill_entire_app
    }

    pub fn set_kill_entire_app(&mut self, enabled: bool) -> bool {
        if self.kill_entire_app == enabled {
            return false;
        }
        self.kill_entire_app = enabled;
        true
    }
}

pub fn footer(
    focus: &FocusHandle,
    update: Option<&UpdateInfo>,
    dispatch: impl Fn(Action, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let dispatch: Dispatch = Rc::new(dispatch);
    let key_click = dispatch.clone();
    let click = dispatch.clone();
    let feedback_click = dispatch.clone();
    let update_click = dispatch.clone();
    div()
        .debug_selector(|| "monitor-footer".into())
        .flex()
        .items_center()
        .gap_2()
        .h(px(FOOTER_HEIGHT))
        // Compensate for the font's visible glyph box sitting slightly below
        // the line-box center, so the text is visually centered in the bar.
        .pb(px(2.5))
        .flex_shrink_0()
        .border_t_1()
        .border_color(rgb(BORDER))
        .text_size(px(12.))
        .line_height(px(16.))
        .child(
            footer_button("settings-open")
                .cursor_pointer()
                .hover(|style| style.underline())
                .debug_selector(|| "settings-open".into())
                .track_focus(focus)
                .tab_stop(true)
                .focus_visible(|style| style.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                .on_key_down(move |event, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        key_click(Action::Open, window, cx);
                        cx.stop_propagation();
                    }
                })
                .on_click(move |_, window, cx| click(Action::Open, window, cx))
                .child("Settings"),
        )
        .child(
            footer_button("feedback")
                .debug_selector(|| "feedback".into())
                .child("Feedback")
                .cursor_pointer()
                .hover(|style| style.underline())
                .on_click(move |_, window, cx| feedback_click(Action::Feedback, window, cx)),
        )
        .child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("version-label")
                        .debug_selector(|| "version-label".into())
                        .text_color(rgb(MUTED))
                        .child(format!("CMND · v{VERSION}")),
                )
                .when_some(update, move |row, _update| {
                    row.child(
                        div()
                            .id("update-tag")
                            .debug_selector(|| "update-tag".into())
                            .cursor_pointer()
                            .rounded_md()
                            .bg(rgb(0xdc2626))
                            .px(px(6.))
                            .py(px(1.))
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .hover(|style| style.bg(rgb(0xb91c1c)))
                            .on_click(move |_, window, cx| {
                                update_click(Action::OpenUpdate, window, cx)
                            })
                            .child("Update"),
                    )
                }),
        )
}

pub fn dialog(
    page: Page,
    prefs: Preferences,
    app_icon: Option<&Arc<RenderImage>>,
    focus: &FocusHandle,
    dispatch: impl Fn(Action, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let dispatch: Dispatch = Rc::new(dispatch);
    let escape = dispatch.clone();
    let dismiss = dispatch.clone();
    let app_icon = app_icon.cloned();
    let panel_height = match page {
        Page::Basic => 600.,
        Page::About => 600.,
    };
    let content = match page {
        Page::Basic => div()
            .debug_selector(|| "settings-basic-page".into())
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(page_title("General"))
            .child(section(
                "Appearance",
                group_card(
                    div()
                        .flex()
                        .flex_col()
                        .child(style_row(prefs.cell_style(), &dispatch))
                        .child(gray_row(prefs.gray_cells(), &dispatch))
                        .child(usage_row(prefs.scale_to_usage(), &dispatch))
                        .child(background_row(prefs.gray_background(), &dispatch)),
                ),
            ))
            .child(section(
                "Refresh",
                group_card(
                    div()
                        .flex()
                        .flex_col()
                        .child(frequency_row("Cells", Area::Cells, prefs, false, &dispatch))
                        .child(frequency_row("Metric Cards", Area::Cards, prefs, true, &dispatch)),
                ),
            ))
            .child(section(
                "Processes",
                group_card(kill_app_row(prefs.kill_entire_app(), &dispatch)),
            ))
            .child(caption(
                "Changes take effect immediately and are saved automatically.",
            )),
        Page::About => div()
            .debug_selector(|| "settings-about-page".into())
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .when_some(app_icon, |column, icon| {
                        column.child(img(icon).size(px(128.)))
                    })
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(SETTINGS_TEXT))
                            .child("CMND"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(SETTINGS_SUBTEXT))
                            .child(format!("Version {VERSION}")),
                    )
            )
            .child(section(
                "Details",
                group_card(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .px(px(14.))
                                .py(px(12.))
                                .child("Description")
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(rgb(SETTINGS_SUBTEXT))
                                        .child(
                                            "A system activity monitor for CPU, memory, network, and disk usage.",
                                        ),
                                ),
                        )
                        .child(row_divider())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(16.))
                                .px(px(14.))
                                .py(px(10.))
                                .child("License")
                                .child(
                                    div()
                                        .text_color(rgb(SETTINGS_SUBTEXT))
                                        .child(LICENSE),
                                ),
                        ),
                ),
            ))
            .child(section(
                "Contact",
                group_card(
                    div()
                        .flex()
                        .flex_col()
                        .child(project_row(
                            "settings-contact-discord",
                            "Discord",
                            "Join the community on Discord.",
                            DISCORD_URL,
                            false,
                        ))
                        .child(contact_info_row(
                            "settings-contact-qq",
                            "QQ",
                            QQ_CONTACT,
                            true,
                        )),
                ),
            ))
            .child(user_section(group_card(
                div()
                    .flex()
                    .flex_col()
                    .child(project_row(
                        "settings-project-tidereader",
                        "Tide Reader",
                        "A free, cross-platform ebook reader for TXT, EPUB, and PDF.",
                        TIDEREADER_URL,
                        false,
                    ))
                    .child(project_row(
                        "settings-project-envis",
                        "Envis",
                        "A modern cross-platform development environment and service manager.",
                        ENVIS_URL,
                        false,
                    ))
                    .child(project_row(
                        "settings-project-marcdown",
                        "MarcDown",
                        "A lightweight, split-pane Markdown editor.",
                        MARCDOWN_URL,
                        false,
                    ))
                    .child(project_row(
                        "settings-project-daji",
                        "Daji",
                        "An AI-powered desktop app for generating and running code.",
                        DAJI_URL,
                        true,
                    )),
            ))),
    };

    div()
        .id("settings-overlay")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p_3()
        .track_focus(focus)
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                escape(Action::Close, window, cx);
                cx.stop_propagation();
            }
        })
        .child(
            div()
                .id("settings-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x00000030))
                .on_click(move |_, window, cx| dismiss(Action::Close, window, cx)),
        )
        .child(
            div()
                .id("settings-panel")
                .relative()
                .occlude()
                .w(px(620.))
                .max_w_full()
                .h(px(panel_height))
                .max_h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(20.))
                .bg(rgb(SETTINGS_BG))
                .border_1()
                .border_color(rgba(0x0000001f))
                .shadow_lg()
                .debug_selector(|| "settings-panel".into())
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .h(px(38.))
                        .rounded_t(px(20.))
                        .bg(rgb(SETTINGS_HEADER))
                        .border_b_1()
                        .border_color(rgb(0xdcdce2))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(SETTINGS_TEXT))
                                .child("Settings"),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(8.))
                                .top(px(5.))
                                .child(close_button(&dispatch)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .w(px(140.))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .p(px(10.))
                                .rounded_bl(px(20.))
                                .bg(rgb(SETTINGS_SIDEBAR))
                                .border_r_1()
                                .border_color(rgb(0xdcdce2))
                                .child(sidebar_button(
                                    "settings-basic",
                                    "General",
                                    SidebarIcon::General,
                                    Action::Show(Page::Basic),
                                    page == Page::Basic,
                                    &dispatch,
                                ))
                                .child(sidebar_button(
                                    "settings-about",
                                    "About",
                                    SidebarIcon::About,
                                    Action::Show(Page::About),
                                    page == Page::About,
                                    &dispatch,
                                )),
                        )
                        .child(
                            div()
                                .id("settings-content")
                                .debug_selector(|| "settings-content".into())
                                .flex_1()
                                .min_w_0()
                                .overflow_y_scroll()
                                .rounded_br(px(20.))
                                .bg(rgb(SETTINGS_BG))
                                .px(px(20.))
                                .pt(px(18.))
                                .pb(px(22.))
                                .text_size(px(13.))
                                .text_color(rgb(SETTINGS_TEXT))
                                .child(content),
                        ),
                ),
        )
}

#[derive(Clone, Copy)]
enum SidebarIcon {
    General,
    About,
}

fn page_title(title: &'static str) -> impl IntoElement {
    div()
        .text_size(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(SETTINGS_TEXT))
        .child(title)
}

fn caption(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(11.))
        .line_height(px(15.))
        .text_color(rgb(SETTINGS_SUBTEXT))
        .child(text)
}

fn section(title: &'static str, card: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(SETTINGS_SUBTEXT))
                .child(title),
        )
        .child(card)
}

fn group_card(children: impl IntoElement) -> impl IntoElement {
    div()
        .rounded(px(10.))
        .bg(rgb(SETTINGS_GROUP))
        .border_1()
        .border_color(rgb(SETTINGS_GROUP_BORDER))
        .overflow_hidden()
        .shadow_xs()
        .child(children)
}

fn about_url(id: &'static str, value: &'static str, url: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(rgb(SETTINGS_BLUE))
        .hover(|style| style.underline())
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(value)
}

fn user_section(card: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(SETTINGS_SUBTEXT))
                        .child("About User"),
                )
                .child(about_url("settings-author-link", "xopenbeta", AUTHOR_URL)),
        )
        .child(card)
}

fn contact_info_row(
    id: &'static str,
    label: &'static str,
    value: &'static str,
    last: bool,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .px(px(14.))
        .py(px(10.))
        .when(!last, |row| {
            row.border_b_1().border_color(rgb(SETTINGS_SEPARATOR))
        })
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(SETTINGS_TEXT))
                .child(label),
        )
        .child(div().text_color(rgb(SETTINGS_SUBTEXT)).child(value))
}

fn project_row(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    url: &'static str,
    last: bool,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .px(px(14.))
        .py(px(10.))
        .when(!last, |row| {
            row.border_b_1().border_color(rgb(SETTINGS_SEPARATOR))
        })
        .hover(|style| style.bg(rgb(0xf5f5f7)))
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(SETTINGS_TEXT))
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(15.))
                        .text_color(rgb(SETTINGS_SUBTEXT))
                        .child(description),
                ),
        )
        .child(project_chevron())
}

fn project_chevron() -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            let at = |x: f32, y: f32| bounds.origin + point(px(width * x), px(height * y));
            let mut builder = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: 1.4,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
            builder.move_to(at(0.35, 0.22));
            builder.line_to(at(0.65, 0.5));
            builder.line_to(at(0.35, 0.78));
            if let Ok(path) = builder.build() {
                let color: Hsla = rgb(0x8e8e93).into();
                window.paint_path(path, color);
            }
        },
    )
    .size(px(12.))
}

fn row_divider() -> impl IntoElement {
    div().h(px(1.)).flex_shrink_0().bg(rgb(SETTINGS_SEPARATOR))
}

fn setting_row(
    label: &'static str,
    description: Option<&'static str>,
    control: impl IntoElement,
    last: bool,
) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .min_h(px(46.))
        .px(px(14.))
        .py(px(8.))
        .when(!last, |row| {
            row.border_b_1().border_color(rgb(SETTINGS_SEPARATOR))
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(150.))
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(SETTINGS_TEXT))
                        .child(label),
                )
                .when_some(description, |column, text| {
                    column.child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(rgb(SETTINGS_SUBTEXT))
                            .child(text),
                    )
                }),
        )
        .child(div().flex_shrink_0().child(control))
}

fn style_row(style: CellStyle, dispatch: &Dispatch) -> impl IntoElement {
    let options = vec![
        (
            CellStyle::Default,
            "Default Style",
            "settings-style-default".to_string(),
        ),
        (
            CellStyle::Cells,
            "Cell Style",
            "settings-style-cells".to_string(),
        ),
    ];
    setting_row(
        "Cell Style",
        None,
        segmented(options, style, Action::SetStyle, dispatch),
        false,
    )
}

fn gray_row(enabled: bool, dispatch: &Dispatch) -> impl IntoElement {
    setting_row(
        "Gray cells",
        Some("Use light gray cells instead of the colorful palette."),
        switch(
            "settings-gray-toggle",
            enabled,
            Action::SetGrayCells,
            dispatch,
        ),
        false,
    )
}

fn usage_row(enabled: bool, dispatch: &Dispatch) -> impl IntoElement {
    setting_row(
        "Scale cells to total usage",
        Some("Cells fill the bottom slice matching total CPU, memory or disk usage."),
        switch(
            "settings-usage-toggle",
            enabled,
            Action::SetScaleToUsage,
            dispatch,
        ),
        false,
    )
}

fn background_row(enabled: bool, dispatch: &Dispatch) -> impl IntoElement {
    setting_row(
        "Gray background",
        Some("Use the same light gray as the metric cards behind the cells."),
        switch(
            "settings-background-toggle",
            enabled,
            Action::SetGrayBackground,
            dispatch,
        ),
        true,
    )
}

fn kill_app_row(enabled: bool, dispatch: &Dispatch) -> impl IntoElement {
    setting_row(
        "End entire app",
        Some("End the top-level app and its child processes instead of only the selected process."),
        switch(
            "settings-kill-app-toggle",
            enabled,
            Action::SetKillEntireApp,
            dispatch,
        ),
        true,
    )
}

fn frequency_row(
    label: &'static str,
    area: Area,
    prefs: Preferences,
    last: bool,
    dispatch: &Dispatch,
) -> impl IntoElement {
    let selected = prefs.interval(area).as_secs();
    let options = INTERVALS
        .into_iter()
        .map(|seconds| {
            (
                seconds,
                interval_label(seconds),
                format!("settings-{area:?}-{seconds}"),
            )
        })
        .collect();
    setting_row(
        label,
        None,
        segmented(
            options,
            selected,
            move |seconds| Action::Set(area, seconds),
            dispatch,
        ),
        last,
    )
}

fn interval_label(seconds: u64) -> &'static str {
    match seconds {
        1 => "1 s",
        2 => "2 s",
        5 => "5 s",
        _ => "10 s",
    }
}

fn segmented<T: Copy + PartialEq + 'static>(
    options: Vec<(T, &'static str, String)>,
    selected: T,
    action: impl Fn(T) -> Action + 'static,
    dispatch: &Dispatch,
) -> impl IntoElement {
    let action: Rc<dyn Fn(T) -> Action> = Rc::new(action);
    div()
        .h(px(26.))
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(rgb(SETTINGS_SEGMENT))
        .children(options.into_iter().map(|(option, label, debug_id)| {
            let dispatch = dispatch.clone();
            let action = action.clone();
            let is_selected = option == selected;
            let selector = debug_id.clone();
            div()
                .id(debug_id)
                .debug_selector(move || selector.clone().into())
                .cursor_pointer()
                .h_full()
                .min_w(px(36.))
                .px(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(rgb(SETTINGS_SUBTEXT))
                .when(is_selected, |segment| {
                    segment
                        .bg(rgb(SETTINGS_GROUP))
                        .text_color(rgb(SETTINGS_TEXT))
                        .shadow_sm()
                })
                .when(!is_selected, |segment| {
                    segment.hover(|style| style.text_color(rgb(SETTINGS_TEXT)))
                })
                .on_click(move |_, window, cx| dispatch(action(option), window, cx))
                .child(label)
        }))
}

fn switch(
    id: &'static str,
    enabled: bool,
    action: fn(bool) -> Action,
    dispatch: &Dispatch,
) -> impl IntoElement {
    let dispatch = dispatch.clone();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .w(px(38.))
        .h(px(22.))
        .p(px(2.))
        .rounded(px(11.))
        .bg(if enabled {
            rgb(SETTINGS_BLUE)
        } else {
            rgb(SETTINGS_SWITCH_OFF)
        })
        .flex()
        .items_center()
        .when(enabled, |track| track.justify_end())
        .on_click(move |_, window, cx| dispatch(action(!enabled), window, cx))
        .child(
            div()
                .size(px(18.))
                .rounded(px(9.))
                .bg(rgb(0xffffff))
                .shadow_sm(),
        )
}

fn sidebar_button(
    id: &'static str,
    label: &'static str,
    icon: SidebarIcon,
    action: Action,
    selected: bool,
    dispatch: &Dispatch,
) -> impl IntoElement {
    let dispatch = dispatch.clone();
    let icon_color: Hsla = if selected {
        rgb(0xffffff).into()
    } else {
        rgb(0x5f5f64).into()
    };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(30.))
        .px(px(8.))
        .rounded(px(7.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .when(selected, |button| {
            button.bg(rgb(SETTINGS_BLUE)).text_color(rgb(0xffffff))
        })
        .when(!selected, |button| {
            button
                .text_color(rgb(SETTINGS_TEXT))
                .hover(|style| style.bg(rgba(0x0000000d)))
        })
        .on_click(move |_, window, cx| dispatch(action, window, cx))
        .child(sidebar_icon(icon, icon_color))
        .child(label)
}

fn sidebar_icon(icon: SidebarIcon, color: Hsla) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            let at = |x: f32, y: f32| bounds.origin + point(px(width * x), px(height * y));
            let mut builder = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: 1.4,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
            match icon {
                SidebarIcon::General => {
                    for (y, tick) in [(0.26, 0.36), (0.5, 0.64), (0.74, 0.42)] {
                        builder.move_to(at(0.18, y));
                        builder.line_to(at(0.82, y));
                        builder.move_to(at(tick, y - 0.10));
                        builder.line_to(at(tick, y + 0.10));
                    }
                }
                SidebarIcon::About => {
                    let radius = 0.32;
                    for step in 0..=16 {
                        let angle = step as f32 / 16.0 * TAU;
                        let point = at(0.5 + radius * angle.cos(), 0.5 + radius * angle.sin());
                        if step == 0 {
                            builder.move_to(point);
                        } else {
                            builder.line_to(point);
                        }
                    }
                    builder.move_to(at(0.5, 0.30));
                    builder.line_to(at(0.5, 0.34));
                    builder.move_to(at(0.5, 0.43));
                    builder.line_to(at(0.5, 0.68));
                }
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(16.))
}

fn close_button(dispatch: &Dispatch) -> impl IntoElement {
    let dispatch = dispatch.clone();
    div()
        .id("settings-close")
        .debug_selector(|| "settings-close".into())
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .hover(|style| style.bg(rgba(0x00000012)))
        .on_click(move |_, window, cx| dispatch(Action::Close, window, cx))
        .child(close_icon())
}

fn close_icon() -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            let at = |x: f32, y: f32| bounds.origin + point(px(width * x), px(height * y));
            let mut builder = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: 1.6,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
            builder.move_to(at(0.28, 0.28));
            builder.line_to(at(0.72, 0.72));
            builder.move_to(at(0.72, 0.28));
            builder.line_to(at(0.28, 0.72));
            if let Ok(path) = builder.build() {
                let color: Hsla = rgb(0x3a3a3c).into();
                window.paint_path(path, color);
            }
        },
    )
    .size(px(14.))
}

fn footer_button(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).px_2().py_1().rounded_md()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_values_leave_the_other_setting_unchanged() {
        assert_eq!(
            Preferences::parse("cells=2\ncards=bogus\n"),
            Preferences {
                cells: 2,
                cards: 1,
                ..Preferences::default()
            }
        );
        assert_eq!(
            Preferences::parse("cells=0\ncards=10\n"),
            Preferences {
                cells: 5,
                cards: 10,
                ..Preferences::default()
            }
        );
        assert_eq!(
            Preferences::parse("other=1\nnot a setting\n"),
            Preferences::default()
        );
    }

    #[test]
    fn saves_and_reloads_only_the_latest_settings() {
        let scratch =
            std::env::temp_dir().join(format!("cmnd-settings-test-{}", std::process::id()));
        let path = scratch.join("settings.conf");
        assert_eq!(Preferences::load(&path), Preferences::default());
        Preferences {
            cells: 2,
            cards: 5,
            style: CellStyle::Cells,
            gray_cells: true,
            scale_to_usage: true,
            gray_background: true,
            kill_entire_app: true,
        }
        .save(&path)
        .unwrap();
        let latest = Preferences {
            cells: 1,
            cards: 10,
            style: CellStyle::Default,
            gray_cells: false,
            scale_to_usage: false,
            gray_background: false,
            kill_entire_app: false,
        };
        latest.save(&path).unwrap();
        assert_eq!(Preferences::load(&path), latest);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&scratch).unwrap();
    }
    #[test]
    fn style_is_persisted_and_defaults_to_the_current_style() {
        assert_eq!(Preferences::default().cell_style(), CellStyle::Default);
        assert_eq!(
            Preferences::parse("style=cells\n").cell_style(),
            CellStyle::Cells
        );
        assert_eq!(
            Preferences::parse("style=default\n").cell_style(),
            CellStyle::Default
        );
        assert_eq!(
            Preferences::parse("style=bogus\n").cell_style(),
            CellStyle::Default
        );
        let mut prefs = Preferences::default();
        assert!(!prefs.set_style(CellStyle::Default));
        assert!(prefs.set_style(CellStyle::Cells));
        assert_eq!(prefs.cell_style(), CellStyle::Cells);
    }
    #[test]
    fn gray_cells_default_off_and_persist() {
        assert!(!Preferences::default().gray_cells());
        assert!(!Preferences::parse("gray_cells=false\n").gray_cells());
        assert!(Preferences::parse("gray_cells=true\n").gray_cells());
        assert!(!Preferences::parse("gray_cells=bogus\n").gray_cells());
        let mut prefs = Preferences::default();
        assert!(!prefs.set_gray_cells(false));
        assert!(prefs.set_gray_cells(true));
        assert!(prefs.gray_cells());
    }

    #[test]
    fn usage_scaling_defaults_off_and_persists() {
        assert!(!Preferences::default().scale_to_usage());
        assert!(!Preferences::parse("scale_to_usage=false\n").scale_to_usage());
        assert!(Preferences::parse("scale_to_usage=true\n").scale_to_usage());
        assert!(!Preferences::parse("scale_to_usage=bogus\n").scale_to_usage());
        let mut prefs = Preferences::default();
        assert!(!prefs.set_scale_to_usage(false));
        assert!(prefs.set_scale_to_usage(true));
        assert!(prefs.scale_to_usage());
    }

    #[test]
    fn kill_entire_app_defaults_off_and_persists() {
        assert!(!Preferences::default().kill_entire_app());
        assert!(!Preferences::parse("kill_entire_app=false\n").kill_entire_app());
        assert!(Preferences::parse("kill_entire_app=true\n").kill_entire_app());
        assert!(!Preferences::parse("kill_entire_app=bogus\n").kill_entire_app());
        let mut prefs = Preferences::default();
        assert!(!prefs.set_kill_entire_app(false));
        assert!(prefs.set_kill_entire_app(true));
        assert!(prefs.kill_entire_app());
    }

    #[test]
    fn gray_background_defaults_platform_specific_and_persists() {
        let platform_default = cfg!(target_os = "windows");
        assert_eq!(Preferences::default().gray_background(), platform_default);
        assert!(!Preferences::parse("gray_background=false\n").gray_background());
        assert!(Preferences::parse("gray_background=true\n").gray_background());
        assert_eq!(
            Preferences::parse("gray_background=bogus\n").gray_background(),
            platform_default
        );
        let mut prefs = Preferences::default();
        assert!(prefs.set_gray_background(!platform_default));
        assert_eq!(prefs.gray_background(), !platform_default);
        assert!(prefs.set_gray_background(platform_default));
        assert_eq!(prefs.gray_background(), platform_default);
    }
}
