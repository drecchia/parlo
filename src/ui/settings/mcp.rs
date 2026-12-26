//! The "MCP" settings: the switch, where the server stands, its address,
//! port, URL and token. The token itself is never drawn.

use std::net::IpAddr;

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::gettext;
use crate::mcp::host::{self, Status};
use crate::model::Action;
use crate::theme::{self, Icon};

use super::{Section, Text, translated};

/// The lowest port the server may take: the ones below need special rights.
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

/// The section, with the status, address, port, URL and token rows.
pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let palette = app.palette;
    let on = app.settings.mcp_server;
    let loopback = host::is_loopback(&app.settings.mcp_address);
    let url = host::endpoint(&app.settings.mcp_address, app.settings.mcp_port);

    let mut section = Section::new(translated(locale, "MCP"));
    section.toggle(
        translated(locale, "Enable MCP server"),
        translated(
            locale,
            "Lets MCP clients such as Claude or Codex read your chats over HTTP while the app runs. Off while the app lock is set.",
        ),
        |settings| &mut settings.mcp_server,
    );
    if on {
        let status = match app.mcp.status() {
            Status::Off => translated(locale, "Off"),
            Status::AppLocked => translated(locale, "Off while the app lock is set"),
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
    section.toggle(
        translated(locale, "Let AI agents send messages"),
        translated(
            locale,
            "Also allows sending messages and marking chats read. They can send to anyone you can message.",
        ),
        |settings| &mut settings.mcp_allow_write,
    );
    section.row(
        translated(locale, "Address"),
        if loopback {
            translated(
                locale,
                "127.0.0.1 keeps the server on this computer. Another address, such as 0.0.0.0, opens it to your network.",
            )
        } else {
            translated(
                locale,
                "Open to your network over plain HTTP: anyone who can watch it can read the token and your messages. The token is always required here. Use 127.0.0.1 unless you need this.",
            )
        },
        move |ui, app| {
            let id = egui::Id::unique("settings-mcp-address-draft");
            let mut draft = ui
                .data(|data| data.get_temp::<String>(id))
                .unwrap_or_else(|| app.settings.mcp_address.clone());
            let response = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .fork_hint(ui, host::DEFAULT_ADDRESS)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(140.0),
            );
            if response.lost_focus() {
                ui.data_mut(|data| data.remove::<String>(id));
                let draft = draft.trim();
                if draft.parse::<IpAddr>().is_ok() {
                    if draft != app.settings.mcp_address {
                        app.settings.mcp_address = draft.to_owned();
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
        translated(
            locale,
            "Changing the address or the port moves the server at once.",
        ),
        move |ui, app| {
            let id = egui::Id::unique("settings-mcp-port-draft");
            let mut draft = ui
                .data(|data| data.get_temp::<String>(id))
                .unwrap_or_else(|| app.settings.mcp_port.to_string());
            let response = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .fork_hint(ui, host::DEFAULT_PORT.to_string())
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(80.0),
            );
            if response.lost_focus() {
                ui.data_mut(|data| data.remove::<String>(id));
                match draft.trim().parse::<u16>() {
                    Ok(port) if port >= MIN_PORT => {
                        if port != app.settings.mcp_port {
                            app.settings.mcp_port = port;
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
    section.row(
        translated(locale, "Server URL"),
        filled(
            translated(
                locale,
                "Point your MCP client at {url}, for example: claude mcp add --transport http whatsapp {url}",
            ),
            "url",
            &url,
        ),
        move |ui, app| {
            let label = gettext(app.locale, "Copy URL");
            if theme::soft_button(ui, &palette, Some(Icon::Copy), &label, false).clicked() {
                ui.ctx().copy_text(url);
                app.toast(gettext(app.locale, "URL copied"));
            }
        },
    );
    section.toggle(
        translated(locale, "Require access token"),
        translated(
            locale,
            "Clients send it as \"Authorization: Bearer\" followed by the token. Always required on an address other than 127.0.0.1.",
        ),
        |settings| &mut settings.mcp_require_token,
    );
    if on && (app.settings.mcp_require_token || !loopback) {
        section.row(
            translated(locale, "Token"),
            translated(
                locale,
                "Kept in the OS keyring. A new token stops the old one at once.",
            ),
            move |ui, app| {
                let token = app.mcp.token();
                let loaded = token.is_some();
                let copy_label = gettext(app.locale, "Copy token");
                let copy = ui
                    .add_enabled_ui(loaded, |ui| {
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
                    app.mcp.regenerate_token();
                }
            },
        );
    }
    section
}
