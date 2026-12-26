//! The "HTTP API" settings: the switch, where the server stands, its
//! address, port and token. The token itself is never drawn.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::http_api::Status;
use crate::i18n::gettext;
use crate::model::Action;
use crate::theme::{self, Icon};

use super::{Section, Text, translated};

/// The lowest port the API may take: the ones below need special rights.
const MIN_PORT: u16 = 1024;

/// A translated template with `{name}` filled in, keeping the English
/// source for the settings search.
fn filled(text: Text, name: &str, value: &str) -> Text {
    let name = format!("{{{name}}}");
    Text {
        shown: text.shown.replace(&name, value).into(),
        source: text.source.replace(&name, value).into(),
    }
}

/// The section, with the status, address, port and token rows.
pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let palette = app.palette;
    let port = app.settings.http_api_port;
    let address = app.settings.http_api_address.trim().to_owned();
    let ip = address.parse::<IpAddr>().ok();
    // How a program on this computer reaches it; a wildcard address
    // accepts connections on 127.0.0.1 too.
    let reach = match ip {
        Some(IpAddr::V4(ip)) if ip.is_unspecified() => {
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port).to_string()
        }
        Some(IpAddr::V6(ip)) if ip.is_unspecified() => {
            SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port).to_string()
        }
        Some(ip) => SocketAddr::new(ip, port).to_string(),
        None => format!("{address}:{port}"),
    };

    let mut section = Section::new(translated(locale, "HTTP API"));
    section.toggle(
        translated(locale, "Local HTTP API"),
        translated(
            locale,
            "Lets other programs send messages through your accounts. Every request needs the token below. The queue paces the sends, but WhatsApp still bans accounts it finds sending automatically.",
        ),
        |settings| &mut settings.http_api,
    );
    if app.settings.http_api {
        let status = match app.http_api.status() {
            Status::Off => translated(locale, "Off"),
            Status::Starting => translated(locale, "Starting…"),
            Status::Listening(listening) => filled(
                translated(locale, "Listening on {address}"),
                "address",
                &format!("http://{listening}"),
            ),
            Status::Failed(error) => filled(
                translated(locale, "Could not start: {error}"),
                "error",
                &error,
            ),
        };
        section.row(translated(locale, "Status"), status, |_, _| {});
    }
    section.row(
        translated(locale, "Address"),
        if ip.is_some_and(|ip| ip.is_loopback()) {
            translated(
                locale,
                "127.0.0.1 keeps the API on this computer. Another address, such as 0.0.0.0, opens it to your network.",
            )
        } else {
            translated(
                locale,
                "Open to your network over plain HTTP: anyone who can watch it can read the token and your messages. Use 127.0.0.1 unless you need this.",
            )
        },
        move |ui, app| {
            let id = egui::Id::unique("settings-http-api-address-draft");
            let mut draft = ui
                .data(|data| data.get_temp::<String>(id))
                .unwrap_or_else(|| app.settings.http_api_address.clone());
            let response = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .fork_hint(ui, crate::http_api::DEFAULT_ADDRESS)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(140.0),
            );
            if response.lost_focus() {
                ui.data_mut(|data| data.remove::<String>(id));
                let draft = draft.trim();
                if draft.parse::<IpAddr>().is_ok() {
                    if draft != app.settings.http_api_address {
                        app.settings.http_api_address = draft.to_owned();
                        app.actions.push(Action::SettingsChanged);
                    }
                } else {
                    app.toast_error(gettext(
                        app.locale,
                        "The address must be an IP address, such as 127.0.0.1 or 0.0.0.0.",
                    ));
                }
            } else if response.has_focus() {
                ui.data_mut(|data| data.insert_temp(id, draft));
            }
        },
    );
    section.row(
        translated(locale, "Port"),
        filled(
            translated(locale, "The API's reference is at {address}."),
            "address",
            &format!("http://{reach}/swagger.json"),
        ),
        move |ui, app| {
            let id = egui::Id::unique("settings-http-api-port-draft");
            let mut draft = ui
                .data(|data| data.get_temp::<String>(id))
                .unwrap_or_else(|| app.settings.http_api_port.to_string());
            let response = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .fork_hint(ui, crate::http_api::DEFAULT_PORT.to_string())
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(80.0),
            );
            if response.lost_focus() {
                ui.data_mut(|data| data.remove::<String>(id));
                match draft.trim().parse::<u16>() {
                    Ok(port) if port >= MIN_PORT => {
                        if port != app.settings.http_api_port {
                            app.settings.http_api_port = port;
                            app.actions.push(Action::SettingsChanged);
                        }
                    }
                    _ => app.toast_error(gettext(
                        app.locale,
                        "The port must be a number from 1024 to 65535.",
                    )),
                }
            } else if response.has_focus() {
                ui.data_mut(|data| data.insert_temp(id, draft));
            }
        },
    );
    if app.settings.http_api {
        section.row(
            translated(locale, "Token"),
            translated(
                locale,
                "Programs send it as \"Authorization: Bearer\" followed by the token. A new token stops the old one at once.",
            ),
            move |ui, app| {
                let token = app.http_api.token();
                let loaded = token.is_some();
                let copy_label = gettext(app.locale, "Copy token");
                let copy = ui
                    .add_enabled_ui(token.is_some(), |ui| {
                        theme::soft_button(ui, &palette, Some(Icon::Copy), &copy_label, false)
                    })
                    .inner;
                if copy.clicked()
                    && let Some(token) = token
                {
                    ui.ctx().copy_text(token);
                    app.toast(gettext(app.locale, "Token copied"));
                }
                let new_label = gettext(app.locale, "New token");
                let renew = ui
                    .add_enabled_ui(loaded, |ui| {
                        theme::soft_button(ui, &palette, Some(Icon::Refresh), &new_label, false)
                    })
                    .inner;
                if renew.clicked() {
                    app.http_api.regenerate_token();
                }
            },
        );
    }
    section
}
