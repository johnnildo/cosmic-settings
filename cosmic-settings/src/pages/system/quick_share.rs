// SPDX-License-Identifier: GPL-3.0-only

//! Quick Share: receive files from Android phones on the same network.
//!
//! The receiver is pombod, a user service; this page turns it on and off with
//! `systemctl --user`, changes its visibility over the session bus, and writes the rest
//! of its settings to cosmic-config, which pombod watches.

use cosmic::widget::{self, editable_input, settings, text};
use cosmic::{Apply, Element, Task};
use cosmic_config::{ConfigGet, ConfigSet};
use cosmic_settings_page::{self as page, Section, section};
use slotmap::SlotMap;
use std::path::PathBuf;

const DAEMON: &str = "/usr/bin/pombod";
const UNIT: &str = "pombod.service";
const BUS_NAME: &str = "io.github.johnnildo.Pombo";
const OBJECT_PATH: &str = "/io/github/johnnildo/Pombo";
const INTERFACE: &str = "io.github.johnnildo.Pombo1";
const CONFIG_ID: &str = "io.github.johnnildo.Pombo";
const CONFIG_VERSION: u64 = 1;
/// `VisibleUntil` meaning "no timer".
const VISIBLE_ALWAYS: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Hidden,
    Timed,
    Always,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    installed: bool,
    receiving: bool,
    /// Unix seconds; 0 hidden, `VISIBLE_ALWAYS` without a timer.
    visible_until: u64,
    host: String,
    device_name: String,
    download_dir: String,
    default_download_dir: String,
    visible_minutes: u32,
    ask_before_receiving: bool,
}

impl Status {
    fn visibility(&self) -> Visibility {
        match self.visible_until {
            0 => Visibility::Hidden,
            VISIBLE_ALWAYS => Visibility::Always,
            _ => Visibility::Timed,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    Loaded(Box<Status>),
    SetReceiving(bool),
    SetVisibility(Visibility),
    NameEdit(bool),
    NameInput(String),
    NameSubmit,
    SetAsk(bool),
    ChooseFolder,
    FolderChosen(Option<PathBuf>),
    Done(Result<(), String>),
}

impl From<Message> for crate::app::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::QuickShare(message).into()
    }
}

impl From<Message> for crate::pages::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::QuickShare(message)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    entity: page::Entity,
    status: Status,
    name_input: String,
    editing_name: bool,
    error: Option<String>,
    busy: bool,
}

impl page::AutoBind<crate::pages::Message> for Page {}

impl page::Page<crate::pages::Message> for Page {
    fn set_id(&mut self, entity: page::Entity) {
        self.entity = entity;
    }

    fn content(
        &self,
        sections: &mut SlotMap<section::Entity, Section<crate::pages::Message>>,
    ) -> Option<page::Content> {
        Some(vec![sections.insert(receiving()), sections.insert(this_device())])
    }

    fn info(&self) -> page::Info {
        page::Info::new("quick-share", "folder-download-symbolic")
            .title(fl!("quick-share"))
            .description(fl!("quick-share", "desc"))
    }

    fn on_enter(&mut self) -> Task<crate::pages::Message> {
        reload()
    }
}

impl Page {
    pub fn update(&mut self, message: Message) -> Task<crate::app::Message> {
        match message {
            Message::Loaded(status) => {
                self.status = *status;
                if !self.editing_name {
                    self.name_input = self.status.device_name.clone();
                }
            }

            Message::SetReceiving(on) if !self.busy => {
                self.busy = true;
                let minutes = self.status.visible_minutes;
                return done(async move {
                    let verb = if on { "enable" } else { "disable" };
                    systemctl(&[verb, "--now", UNIT]).await?;
                    if on {
                        // Turning it on means "let me send something now".
                        set_visible_when_ready(minutes).await?;
                    }
                    Ok(())
                });
            }

            Message::SetVisibility(choice) if !self.busy => {
                self.busy = true;
                let minutes = self.status.visible_minutes;
                return done(async move {
                    write_config("always_visible", choice == Visibility::Always)?;
                    let arg = match choice {
                        Visibility::Hidden => 0,
                        Visibility::Timed => minutes,
                        Visibility::Always => u32::MAX,
                    };
                    set_visible(arg).await
                });
            }

            Message::NameEdit(editing) => self.editing_name = editing,

            Message::NameInput(input) => self.name_input = input,

            Message::NameSubmit => {
                self.editing_name = false;
                let name: String = self.name_input.trim().chars().take(64).collect();
                if name != self.status.device_name {
                    return done(async move { write_config("device_name", name) });
                }
            }

            Message::SetAsk(ask) => {
                return done(async move { write_config("ask_before_receiving", ask) });
            }

            Message::ChooseFolder => {
                return Task::future(async move {
                    let chosen = cosmic::dialog::file_chooser::open::Dialog::new()
                        .title(fl!("quick-share-folder", "choose"))
                        .modal(true)
                        .open_folder()
                        .await;
                    let path = chosen.ok().and_then(|folder| {
                        let url = folder.url();
                        (url.scheme() == "file").then(|| url.to_file_path().ok()).flatten()
                    });
                    Message::FolderChosen(path)
                })
                .map(Into::into);
            }

            Message::FolderChosen(Some(path)) => {
                let value = path.to_string_lossy().into_owned();
                return done(async move { write_config("download_dir", value) });
            }

            Message::FolderChosen(None) => {}

            Message::Done(result) => {
                self.busy = false;
                self.error = result.err().filter(|why| !why.is_empty());
                return reload().map(Into::into);
            }

            Message::SetReceiving(_) | Message::SetVisibility(_) => {}
        }

        Task::none()
    }
}

fn reload() -> Task<crate::pages::Message> {
    Task::future(async move { Message::Loaded(Box::new(load().await)) }).map(Into::into)
}

fn done(
    work: impl std::future::Future<Output = Result<(), String>> + Send + 'static,
) -> Task<crate::app::Message> {
    Task::future(async move { Message::Done(work.await) }).map(Into::into)
}

async fn systemctl(args: &[&str]) -> Result<(), String> {
    let out = tokio::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .await
        .map_err(|why| why.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

async fn proxy() -> zbus::Result<zbus::Proxy<'static>> {
    let conn = zbus::Connection::session().await?;
    zbus::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, INTERFACE).await
}

async fn set_visible(minutes: u32) -> Result<(), String> {
    let proxy = proxy().await.map_err(|why| why.to_string())?;
    proxy
        .call_method("SetVisible", &(minutes,))
        .await
        .map(|_| ())
        .map_err(|why| why.to_string())
}

/// The service needs a moment after `systemctl enable --now` to claim its bus name.
async fn set_visible_when_ready(minutes: u32) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..30 {
        match set_visible(minutes).await {
            Ok(()) => return Ok(()),
            Err(why) => last = why,
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(last)
}

fn config() -> Result<cosmic_config::Config, String> {
    cosmic_config::Config::new(CONFIG_ID, CONFIG_VERSION).map_err(|why| why.to_string())
}

fn write_config<T: serde::Serialize>(key: &str, value: T) -> Result<(), String> {
    config()?.set(key, value).map_err(|why| why.to_string())
}

fn read_config<T: serde::de::DeserializeOwned>(key: &str, default: T) -> T {
    config()
        .ok()
        .and_then(|config| config.get(key).ok())
        .unwrap_or(default)
}

async fn load() -> Status {
    let receiving = tokio::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", UNIT])
        .status()
        .await
        .is_ok_and(|status| status.success());
    let visible_until = if receiving {
        match proxy().await {
            Ok(proxy) => proxy.get_property::<u64>("VisibleUntil").await.unwrap_or(0),
            Err(_) => 0,
        }
    } else {
        0
    };

    Status {
        installed: std::path::Path::new(DAEMON).exists(),
        receiving,
        visible_until,
        host: std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned(),
        device_name: read_config("device_name", String::new()),
        download_dir: read_config("download_dir", String::new()),
        default_download_dir: dirs::download_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default(),
        visible_minutes: read_config("visible_minutes", 10u32).clamp(1, 24 * 60),
        ask_before_receiving: read_config("ask_before_receiving", true),
    }
}

fn until_label(unix: u64) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn receiving() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        enable = fl!("quick-share-enable");
        enable_desc = fl!("quick-share-enable", "desc");
        missing = fl!("quick-share-enable", "missing");
        visibility = fl!("quick-share-visibility");
        hidden = fl!("quick-share-visibility", "hidden");
        always = fl!("quick-share-visibility", "always");
    });

    Section::default()
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;
            let status = &page.status;

            let enable_desc = if status.installed {
                &*desc[enable_desc]
            } else {
                &*desc[missing]
            };
            let mut section = settings::section().add(
                settings::item::builder(&*desc[enable])
                    .description(enable_desc)
                    .toggler(status.receiving, Message::SetReceiving),
            );

            if status.receiving {
                let current = Some(status.visibility());
                let timed = fl!("quick-share-visibility", "timed", minutes = status.visible_minutes);
                let options = [
                    (Visibility::Hidden, desc[hidden].to_string()),
                    (Visibility::Timed, timed),
                    (Visibility::Always, desc[always].to_string()),
                ];
                let mut column = widget::column::with_capacity(4)
                    .spacing(cosmic::theme::spacing().space_xxs)
                    .push(text::body(&*desc[visibility]));
                for (value, label) in options {
                    column = column.push(widget::radio(
                        text::body(label),
                        value,
                        current,
                        Message::SetVisibility,
                    ));
                }
                if status.visibility() == Visibility::Timed {
                    column = column.push(text::caption(fl!(
                        "quick-share-visibility",
                        "until",
                        time = until_label(status.visible_until)
                    )));
                }
                section = section.add(settings::item_row(vec![column.into()]));
            }

            if let Some(error) = &page.error {
                section = section.add(settings::item_row(vec![
                    text::caption(error.as_str()).into(),
                ]));
            }

            section
                .apply(Element::from)
                .map(crate::pages::Message::QuickShare)
        })
}

fn this_device() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        name = fl!("quick-share-name");
        name_desc = fl!("quick-share-name", "desc");
        folder = fl!("quick-share-folder");
        change = fl!("quick-share-folder", "change");
        ask = fl!("quick-share-ask");
        ask_desc = fl!("quick-share-ask", "desc");
    });

    Section::default()
        .title(fl!("quick-share-receiving"))
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;
            let status = &page.status;

            let name_input = editable_input(
                status.host.as_str(),
                &page.name_input,
                page.editing_name,
                Message::NameEdit,
            )
            .width(220.)
            .on_input(Message::NameInput)
            .on_unfocus(Message::NameSubmit)
            .on_submit(|_| Message::NameSubmit);

            let folder_path = if status.download_dir.is_empty() {
                status.default_download_dir.clone()
            } else {
                status.download_dir.clone()
            };
            let folder_control = widget::row::with_capacity(2)
                .spacing(cosmic::theme::spacing().space_xs)
                .align_y(cosmic::iced::Alignment::Center)
                .push(text::body(folder_path))
                .push(widget::button::standard(&*desc[change]).on_press(Message::ChooseFolder));

            settings::section()
                .title(&section.title)
                .add(
                    settings::item::builder(&*desc[name])
                        .description(&*desc[name_desc])
                        .flex_control(name_input),
                )
                .add(settings::item::builder(&*desc[folder]).flex_control(folder_control))
                .add(
                    settings::item::builder(&*desc[ask])
                        .description(&*desc[ask_desc])
                        .toggler(status.ask_before_receiving, Message::SetAsk),
                )
                .apply(Element::from)
                .map(crate::pages::Message::QuickShare)
        })
}
