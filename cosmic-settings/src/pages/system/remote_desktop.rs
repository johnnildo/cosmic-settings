// SPDX-License-Identifier: GPL-3.0-only

//! Remote Desktop: the switches cosmic-rdp-server reads (RDP-008, RDP-010, RDP-013).
//!
//! The listener and its port belong to the machine, so they change through pkexec and
//! `/usr/lib/cosmic-rdp/admin`. Allowing an account is that account's own NT hash file,
//! which needs no privilege.

use cosmic::iced::Alignment;
use cosmic::widget::{self, editable_input, settings, text};
use cosmic::{Apply, Element, Task};
use cosmic_settings_page::{self as page, Section, section};
use slotmap::SlotMap;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

const ADMIN: &str = "/usr/lib/cosmic-rdp/admin";
const SERVER: &str = "/usr/bin/cosmic-rdp-server";
const SYSTEM_CONFIG: &str = "/etc/cosmic-rdp/config.toml";
const UNIT: &str = "cosmic-rdp.service";
const DEFAULT_PORT: u16 = 3389;

#[derive(Clone, Debug, Default)]
pub struct Status {
    installed: bool,
    listening: bool,
    port: u16,
    account_allowed: bool,
    host: String,
    /// (label, address) for each network a client could reach this machine on.
    addresses: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum Message {
    Loaded(Box<Status>),
    SetListening(bool),
    PortEdit(bool),
    PortInput(String),
    PortSubmit,
    SetAccount(bool),
    PasswordInput(String),
    PasswordVisibility,
    PasswordSubmit,
    DialogCancel,
    Done(Result<(), String>),
    PasswordDone(Result<(), String>),
}

impl From<Message> for crate::app::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::RemoteDesktop(message).into()
    }
}

impl From<Message> for crate::pages::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::RemoteDesktop(message)
    }
}

#[derive(Clone, Debug, Default)]
struct PasswordDialog {
    password: String,
    hidden: bool,
    error: Option<String>,
    busy: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    entity: page::Entity,
    status: Status,
    port_input: String,
    editing_port: bool,
    dialog: Option<PasswordDialog>,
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
        Some(vec![
            sections.insert(listener()),
            sections.insert(account()),
            sections.insert(connect()),
        ])
    }

    fn info(&self) -> page::Info {
        page::Info::new("remote-desktop", "network-server-symbolic")
            .title(fl!("remote-desktop"))
            .description(fl!("remote-desktop", "desc"))
    }

    fn on_enter(&mut self) -> Task<crate::pages::Message> {
        reload()
    }

    fn dialog(&self) -> Option<Element<'_, crate::pages::Message>> {
        let dialog = self.dialog.as_ref()?;

        let input = widget::secure_input(
            "",
            &dialog.password,
            Some(Message::PasswordVisibility),
            dialog.hidden,
        )
        .label(fl!("password"))
        .on_input(Message::PasswordInput)
        .on_submit(|_| Message::PasswordSubmit);

        let allow = widget::button::suggested(fl!("remote-desktop-allow-button")).on_press_maybe(
            (!dialog.busy && !dialog.password.is_empty()).then_some(Message::PasswordSubmit),
        );
        let cancel = widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel);

        widget::dialog()
            .title(fl!("remote-desktop-password-title"))
            .body(fl!("remote-desktop-password-body"))
            .control(widget::container(input))
            .primary_action(allow)
            .secondary_action(cancel)
            .tertiary_action(text::body(dialog.error.clone().unwrap_or_default()))
            .apply(Element::from)
            .map(crate::pages::Message::RemoteDesktop)
            .apply(Some)
    }
}

impl Page {
    pub fn update(&mut self, message: Message) -> Task<crate::app::Message> {
        match message {
            Message::Loaded(status) => {
                self.status = *status;
                if !self.editing_port {
                    self.port_input = self.status.port.to_string();
                }
            }

            Message::SetListening(on) if !self.busy => {
                self.busy = true;
                return admin(vec![if on { "enable" } else { "disable" }.into()]);
            }

            Message::PortEdit(editing) => self.editing_port = editing,

            Message::PortInput(input) => self.port_input = input,

            Message::PortSubmit => {
                self.editing_port = false;
                match self.port_input.trim().parse::<u16>() {
                    Ok(port) if port == self.status.port => {}
                    Ok(port) if port >= 1024 && !self.busy => {
                        self.busy = true;
                        return admin(vec!["port".into(), port.to_string()]);
                    }
                    _ => {
                        self.error = Some(fl!("remote-desktop-port", "invalid"));
                        self.port_input = self.status.port.to_string();
                    }
                }
            }

            Message::SetAccount(true) => {
                self.dialog = Some(PasswordDialog {
                    hidden: true,
                    ..Default::default()
                });
                // Settings draws only the selected page's dialog, and from search results
                // that is another page: go to this one so the dialog shows.
                return Task::done(crate::app::Message::Page(self.entity));
            }

            Message::SetAccount(false) => {
                if let Some(path) = hash_path() {
                    if let Err(why) = std::fs::remove_file(&path) {
                        self.error = Some(why.to_string());
                    }
                }
                return reload().map(Into::into);
            }

            Message::PasswordInput(password) => {
                if let Some(dialog) = &mut self.dialog {
                    dialog.password = password;
                    dialog.error = None;
                }
            }

            Message::PasswordVisibility => {
                if let Some(dialog) = &mut self.dialog {
                    dialog.hidden = !dialog.hidden;
                }
            }

            Message::PasswordSubmit => {
                if let Some(dialog) = &mut self.dialog {
                    if dialog.busy || dialog.password.is_empty() {
                        return Task::none();
                    }
                    dialog.busy = true;
                    let password = dialog.password.clone();
                    return Task::future(async move {
                        Message::PasswordDone(store_hash(password, true).await)
                    })
                    .map(Into::into);
                }
            }

            Message::DialogCancel => self.dialog = None,

            Message::PasswordDone(Ok(())) => {
                self.dialog = None;
                return reload().map(Into::into);
            }

            Message::PasswordDone(Err(why)) => {
                if let Some(dialog) = &mut self.dialog {
                    dialog.busy = false;
                    dialog.password.clear();
                    dialog.error = Some(why);
                }
            }

            Message::Done(result) => {
                self.busy = false;
                self.error = result.err().filter(|why| !why.is_empty());
                return reload().map(Into::into);
            }

            Message::SetListening(_) => {}
        }

        Task::none()
    }
}

fn reload() -> Task<crate::pages::Message> {
    Task::future(async move { Message::Loaded(Box::new(load().await)) }).map(Into::into)
}

/// Runs the admin helper through pkexec, which asks for an administrator's password.
fn admin(args: Vec<String>) -> Task<crate::app::Message> {
    Task::future(async move {
        let result = match tokio::process::Command::new("pkexec")
            .arg(ADMIN)
            .args(&args)
            .output()
            .await
        {
            Ok(out) if out.status.success() => Ok(()),
            // 126: the authentication dialog was dismissed, which is not an error.
            Ok(out) if out.status.code() == Some(126) => Err(String::new()),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            Err(why) => Err(why.to_string()),
        };
        Message::Done(result)
    })
    .map(Into::into)
}

/// The caller's NT hash file, where the server looks for it.
fn hash_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("cosmic-rdp").join("nt-hash"))
}

/// Stores the hash of `password` for the calling account. With `verify`, the server
/// checks the password through PAM first, so a typo cannot be stored.
async fn store_hash(password: String, verify: bool) -> Result<(), String> {
    let mut command = tokio::process::Command::new(SERVER);
    command.arg("--set-nt-hash");
    if verify {
        command.arg("--verify");
    }
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|why| why.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(password.as_bytes())
            .await
            .map_err(|why| why.to_string())?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|why| why.to_string())?;
    if out.status.success() {
        Ok(())
    } else if String::from_utf8_lossy(&out.stderr).contains("password is not") {
        Err(fl!("remote-desktop-wrong-password"))
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Called after Users changes the caller's own password: AccountsService takes a
/// ready-made crypt hash, so PAM never sees the change and cannot refresh the RDP hash.
pub async fn refresh_own_hash(password: String) {
    if hash_path().is_some_and(|path| path.exists()) {
        if let Err(why) = store_hash(password, false).await {
            tracing::error!(%why, "failed to refresh the Remote Desktop hash");
        }
    }
}

async fn load() -> Status {
    let listening = tokio::process::Command::new("systemctl")
        .args(["is-active", "--quiet", UNIT])
        .status()
        .await
        .is_ok_and(|status| status.success());

    Status {
        installed: std::path::Path::new(SERVER).exists(),
        listening,
        port: configured_port(),
        account_allowed: hash_path().is_some_and(|path| path.exists()),
        host: std::fs::read_to_string("/proc/sys/kernel/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned(),
        addresses: addresses().await,
    }
}

/// The port the listener uses, read as the server reads it: `port`, else `bind`.
fn configured_port() -> u16 {
    let text = std::fs::read_to_string(SYSTEM_CONFIG).unwrap_or_default();
    let mut port = DEFAULT_PORT;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "port" => port = value.parse().unwrap_or(port),
            "bind" => {
                if let Ok(addr) = value.parse::<std::net::SocketAddr>() {
                    port = addr.port();
                }
            }
            _ => {}
        }
    }
    port
}

/// Global IPv4 addresses, with Tailscale's named as such.
async fn addresses() -> Vec<(String, String)> {
    let Ok(out) = tokio::process::Command::new("ip")
        .args(["-4", "-o", "addr", "show", "scope", "global"])
        .output()
        .await
    else {
        return Vec::new();
    };

    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().skip(1);
            let iface = fields.next()?;
            let address = fields.nth(1)?.split('/').next()?;
            let label = if iface.starts_with("tailscale") {
                fl!("remote-desktop-connect", "tailscale")
            } else {
                fl!("remote-desktop-connect", "network", iface = iface)
            };
            Some((label, address.to_owned()))
        })
        .collect()
}

fn listener() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        enable = fl!("remote-desktop-enable");
        enable_desc = fl!("remote-desktop-enable", "desc");
        missing = fl!("remote-desktop-enable", "missing");
        port = fl!("remote-desktop-port");
        port_desc = fl!("remote-desktop-port", "desc");
    });

    Section::default()
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;

            let enable_desc = if page.status.installed {
                &*desc[enable_desc]
            } else {
                &*desc[missing]
            };
            let enable = settings::item::builder(&*desc[enable])
                .description(enable_desc)
                .toggler(page.status.listening, Message::SetListening);

            let port_input =
                editable_input("", &page.port_input, page.editing_port, Message::PortEdit)
                    .width(120.)
                    .on_input(Message::PortInput)
                    .on_unfocus(Message::PortSubmit)
                    .on_submit(|_| Message::PortSubmit);
            let port = settings::item::builder(&*desc[port])
                .description(&*desc[port_desc])
                .flex_control(port_input);

            let mut section = settings::section().add(enable).add(port);
            if let Some(error) = &page.error {
                section = section.add(settings::item_row(vec![
                    text::caption(error.as_str()).into(),
                ]));
            }

            section
                .apply(Element::from)
                .map(crate::pages::Message::RemoteDesktop)
        })
}

fn account() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        allow = fl!("remote-desktop-allow");
        allow_desc = fl!("remote-desktop-allow", "desc");
    });

    Section::default()
        .title(fl!("remote-desktop-account"))
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;
            settings::section()
                .title(&section.title)
                .add(
                    settings::item::builder(&*desc[allow])
                        .description(&*desc[allow_desc])
                        .toggler(page.status.account_allowed, Message::SetAccount),
                )
                .apply(Element::from)
                .map(crate::pages::Message::RemoteDesktop)
        })
}

fn connect() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        name = fl!("remote-desktop-connect", "name");
    });

    Section::default()
        .title(fl!("remote-desktop-connect"))
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;
            let port = page.status.port;
            let with_port = |host: &str| {
                if port == DEFAULT_PORT {
                    host.to_owned()
                } else {
                    format!("{host}:{port}")
                }
            };

            let mut section = settings::section().title(&section.title).add(
                settings::flex_item(&*desc[name], text::body(with_port(&page.status.host)))
                    .align_items(Alignment::Center),
            );
            for (label, address) in &page.status.addresses {
                section = section.add(
                    settings::flex_item(label.as_str(), text::body(with_port(address)))
                        .align_items(Alignment::Center),
                );
            }

            section
                .apply(Element::from)
                .map(crate::pages::Message::RemoteDesktop)
        })
}
