// SPDX-License-Identifier: GPL-3.0-only

//! Sign-in options: a PIN for signing in with a game controller (GRT-004), as Windows
//! Hello's PIN is set up from Settings.
//!
//! Everything goes through cosmic-pin's socket, which acts only for the calling account
//! and checks the password itself before storing anything.

use cosmic::widget::{self, settings, text};
use cosmic::{Apply, Element, Task};
use cosmic_settings_page::{self as page, Section, section};
use slotmap::SlotMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SOCKET: &str = "/run/cosmic-pin.sock";
const BINARY: &str = "/usr/bin/cosmic-pin";
const MIN_DIGITS: usize = 4;
const MAX_DIGITS: usize = 8;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PinState {
    #[default]
    Unknown,
    NotInstalled,
    /// Installed, but its socket is not listening.
    Stopped,
    Unset,
    Set,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Password,
    Pin,
    Confirm,
}

#[derive(Clone, Debug)]
pub enum Message {
    Loaded(PinState),
    SetUp,
    Remove,
    Input(Field, String),
    Visibility(Field),
    Submit,
    DialogCancel,
    Done(Result<(), String>),
}

impl From<Message> for crate::app::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::SignIn(message).into()
    }
}

impl From<Message> for crate::pages::Message {
    fn from(message: Message) -> Self {
        crate::pages::Message::SignIn(message)
    }
}

#[derive(Clone, Debug)]
enum Dialog {
    SetUp {
        password: String,
        pin: String,
        confirm: String,
        hidden: [bool; 3],
        error: Option<String>,
        busy: bool,
    },
    Remove {
        error: Option<String>,
        busy: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    entity: page::Entity,
    state: PinState,
    dialog: Option<Dialog>,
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
        Some(vec![sections.insert(pin())])
    }

    fn info(&self) -> page::Info {
        page::Info::new("sign-in-options", "dialog-password-symbolic")
            .title(fl!("sign-in-options"))
            .description(fl!("sign-in-options", "desc"))
    }

    fn on_enter(&mut self) -> Task<crate::pages::Message> {
        reload()
    }

    fn dialog(&self) -> Option<Element<'_, crate::pages::Message>> {
        let dialog = match self.dialog.as_ref()? {
            Dialog::SetUp {
                password,
                pin,
                confirm,
                hidden,
                error,
                busy,
            } => {
                let ready = !busy && !password.is_empty() && valid_pin(pin) && pin == confirm;
                let title = if self.state == PinState::Set {
                    fl!("sign-in-pin-change-title")
                } else {
                    fl!("sign-in-pin-setup-title")
                };
                widget::dialog()
                    .title(title)
                    .body(fl!("sign-in-pin-setup-body"))
                    .control(field(fl!("password"), password, Field::Password, hidden[0]))
                    .control(field(fl!("sign-in-pin-new"), pin, Field::Pin, hidden[1]))
                    .control(field(
                        fl!("sign-in-pin-confirm"),
                        confirm,
                        Field::Confirm,
                        hidden[2],
                    ))
                    .primary_action(
                        widget::button::suggested(fl!("sign-in-pin-save"))
                            .on_press_maybe(ready.then_some(Message::Submit)),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .tertiary_action(text::body(match (busy, error) {
                        (true, _) => fl!("sign-in-pin-busy"),
                        (false, Some(error)) => error.clone(),
                        (false, None) => String::new(),
                    }))
            }
            Dialog::Remove { error, busy } => widget::dialog()
                .title(fl!("sign-in-pin-remove-title"))
                .body(fl!("sign-in-pin-remove-body"))
                .primary_action(
                    widget::button::destructive(fl!("sign-in-pin-remove"))
                        .on_press_maybe((!busy).then_some(Message::Submit)),
                )
                .secondary_action(
                    widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                )
                .tertiary_action(text::body(error.clone().unwrap_or_default())),
        };
        dialog
            .apply(Element::from)
            .map(crate::pages::Message::SignIn)
            .apply(Some)
    }
}

impl Page {
    pub fn update(&mut self, message: Message) -> Task<crate::app::Message> {
        match message {
            Message::Loaded(state) => self.state = state,

            Message::SetUp => {
                self.dialog = Some(Dialog::SetUp {
                    password: String::new(),
                    pin: String::new(),
                    confirm: String::new(),
                    hidden: [true; 3],
                    error: None,
                    busy: false,
                });
                // Settings draws only the selected page's dialog, and from search results
                // that is another page: go to this one so the dialog shows.
                return Task::done(crate::app::Message::Page(self.entity));
            }

            Message::Remove => {
                self.dialog = Some(Dialog::Remove {
                    error: None,
                    busy: false,
                });
                // Settings draws only the selected page's dialog, and from search results
                // that is another page: go to this one so the dialog shows.
                return Task::done(crate::app::Message::Page(self.entity));
            }

            Message::Input(which, input) => {
                if let Some(Dialog::SetUp {
                    password,
                    pin,
                    confirm,
                    error,
                    ..
                }) = &mut self.dialog
                {
                    match which {
                        Field::Password => *password = input,
                        // Digits only, and no more than fit.
                        Field::Pin | Field::Confirm => {
                            let digits: String = input
                                .chars()
                                .filter(char::is_ascii_digit)
                                .take(MAX_DIGITS)
                                .collect();
                            if which == Field::Pin {
                                *pin = digits;
                            } else {
                                *confirm = digits;
                            }
                        }
                    }
                    *error = None;
                }
            }

            Message::Visibility(which) => {
                if let Some(Dialog::SetUp { hidden, .. }) = &mut self.dialog {
                    let at = which as usize;
                    hidden[at] = !hidden[at];
                }
            }

            Message::Submit => match &mut self.dialog {
                Some(Dialog::SetUp {
                    password,
                    pin,
                    confirm,
                    busy,
                    error,
                    ..
                }) => {
                    if *busy || password.is_empty() {
                        return Task::none();
                    }
                    if !valid_pin(pin) {
                        *error = Some(fl!("sign-in-pin-digits"));
                        return Task::none();
                    }
                    if pin != confirm {
                        *error = Some(fl!("sign-in-pin-mismatch"));
                        return Task::none();
                    }
                    *busy = true;
                    let line = format!("enroll\t{pin}\t{password}");
                    return Task::future(async move { Message::Done(ask(line).await) })
                        .map(Into::into);
                }
                Some(Dialog::Remove { busy, .. }) => {
                    if *busy {
                        return Task::none();
                    }
                    *busy = true;
                    return Task::future(async move { Message::Done(ask("remove".into()).await) })
                        .map(Into::into);
                }
                None => {}
            },

            Message::DialogCancel => self.dialog = None,

            Message::Done(Ok(())) => {
                self.dialog = None;
                return reload().map(Into::into);
            }

            Message::Done(Err(why)) => match &mut self.dialog {
                Some(Dialog::SetUp {
                    password,
                    busy,
                    error,
                    ..
                }) => {
                    *busy = false;
                    password.clear();
                    *error = Some(why);
                }
                Some(Dialog::Remove { busy, error }) => {
                    *busy = false;
                    *error = Some(why);
                }
                None => {}
            },
        }

        Task::none()
    }
}

fn field(label: String, value: &str, which: Field, hidden: bool) -> widget::TextInput<'_, Message> {
    widget::secure_input("", value, Some(Message::Visibility(which)), hidden)
        .label(label)
        .on_input(move |input| Message::Input(which, input))
        .on_submit(|_| Message::Submit)
}

fn valid_pin(pin: &str) -> bool {
    (MIN_DIGITS..=MAX_DIGITS).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

fn own_name() -> String {
    std::env::var("USER").unwrap_or_default()
}

async fn request(line: String) -> std::io::Result<String> {
    let mut stream = tokio::net::UnixStream::connect(SOCKET).await?;
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await?;
    stream.shutdown().await?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await?;
    Ok(reply.trim_end_matches('\n').to_owned())
}

/// A request that answers `ok` or says why not.
async fn ask(line: String) -> Result<(), String> {
    match request(line).await {
        Ok(reply) if reply == "ok" => Ok(()),
        Ok(reply) if reply == "badpassword" => Err(fl!("sign-in-pin-wrong-password")),
        Ok(reply) => Err(reply.trim_start_matches("error\t").to_owned()),
        Err(why) => Err(why.to_string()),
    }
}

/// Called after Users changes the caller's own password. AccountsService takes a
/// ready-made crypt hash, so PAM never sees the change and cosmic-pin's login hook
/// cannot refresh its copy.
pub async fn refresh_pin(password: String) {
    if load().await != PinState::Set {
        return;
    }
    let line = format!("update\t{}\t{password}", own_name());
    if let Err(why) = ask(line).await {
        tracing::error!(%why, "failed to refresh the PIN's copy of the password");
    }
}

async fn load() -> PinState {
    if !std::path::Path::new(BINARY).exists() {
        return PinState::NotInstalled;
    }
    match request("users".into()).await {
        Ok(reply) => {
            let name = own_name();
            if reply.split('\t').skip(1).any(|user| user == name) {
                PinState::Set
            } else {
                PinState::Unset
            }
        }
        Err(_) => PinState::Stopped,
    }
}

fn reload() -> Task<crate::pages::Message> {
    Task::future(async move { Message::Loaded(load().await) }).map(Into::into)
}

fn pin() -> Section<crate::pages::Message> {
    crate::slab!(descriptions {
        pin_title = fl!("sign-in-pin");
        pin_desc = fl!("sign-in-pin", "desc");
        set = fl!("sign-in-pin", "set");
        unset = fl!("sign-in-pin", "unset");
        missing = fl!("sign-in-pin", "missing");
        stopped = fl!("sign-in-pin", "stopped");
        setup = fl!("sign-in-pin-setup");
        change = fl!("sign-in-pin-change");
        remove = fl!("sign-in-pin-remove");
    });

    Section::default()
        .title(fl!("sign-in-pin"))
        .descriptions(descriptions)
        .view::<Page>(move |_binder, page, section| {
            let desc = &section.descriptions;
            let status = match page.state {
                PinState::Unknown => "",
                PinState::NotInstalled => &*desc[missing],
                PinState::Stopped => &*desc[stopped],
                PinState::Unset => &*desc[unset],
                PinState::Set => &*desc[set],
            };

            let controls: Element<'_, Message> = match page.state {
                PinState::Unset => widget::button::standard(&*desc[setup])
                    .on_press(Message::SetUp)
                    .into(),
                PinState::Set => widget::row::with_children(vec![
                    widget::button::standard(&*desc[change])
                        .on_press(Message::SetUp)
                        .into(),
                    widget::button::destructive(&*desc[remove])
                        .on_press(Message::Remove)
                        .into(),
                ])
                .spacing(8)
                .into(),
                _ => widget::space::horizontal().width(1).into(),
            };

            settings::section()
                .title(&section.title)
                .add(
                    settings::item::builder(&*desc[pin_title])
                        .description(&*desc[pin_desc])
                        .control(controls),
                )
                .add(settings::item_row(vec![text::caption(status).into()]))
                .apply(Element::from)
                .map(crate::pages::Message::SignIn)
        })
}
