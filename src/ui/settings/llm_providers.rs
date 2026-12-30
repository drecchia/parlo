//! Parlo (fork): Settings > Providers ([`crate::llm_providers`]): the list of
//! language model providers, the form that adds or edits one, and the
//! confirmation that removes one.
//!
//! The form and the confirmation belong to the view: they live in a
//! thread-local of the window's thread, never in the settings, and start
//! over once Settings is left. The key typed leaves the form only for the
//! keyring's thread. The settings file receives the name, the kind and the
//! endpoint once the form is saved, and only after the keyring kept the
//! key when one was typed, so a failed save changes nothing.

use std::cell::RefCell;

use zeroize::Zeroizing;

use crate::announcer::Category;
use crate::app::App;
use crate::fork_text::{self, FieldExt};
use crate::i18n::Locale;
use crate::llm_providers::i18n::{error_text, gettext, kind_label};
use crate::llm_providers::keys::{self, Status};
use crate::llm_providers::{
    self as providers, Draft, KeyChange, Kind, Problems, Provider, ProviderId, SavedKey,
};
use crate::model::Action;
use crate::theme::{self, Icon, Palette};

use super::{Section, Text, theme_option, widgets};

/// A string of this section, from the feature's own catalog, with its
/// English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: gettext(locale, source),
        source: source.into(),
    }
}

/// A field of the form, in the order it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Kind,
    Name,
    Endpoint,
    Key,
}

/// The add or edit form.
#[derive(Default)]
struct Form {
    /// The provider edited; `None` adds one.
    editing: Option<ProviderId>,
    draft: Draft,
    /// Shown once Save was pressed, and checked again as the fields change.
    problems: Option<Problems>,
    /// The provider saved once the keyring keeps its key; nothing reaches
    /// the settings before.
    pending: Option<Provider>,
    /// Why the key could not be saved.
    key_failed: Option<&'static str>,
    /// The field to focus on the next frame.
    focus: Option<Field>,
}

/// Where keyboard focus goes once a form or a confirmation closes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Refocus {
    Add,
    Edit(ProviderId),
    Remove(ProviderId),
}

/// What the section shows besides the list.
#[derive(Default)]
struct View {
    form: Option<Form>,
    /// The provider whose removal waits for a confirmation.
    removing: Option<ProviderId>,
    /// Focus the confirmation's Cancel on the next frame.
    focus_cancel: bool,
    refocus: Option<Refocus>,
    /// The pass the section was last drawn in; 0 before the first.
    drawn: u64,
}

impl View {
    /// Whether a form or a confirmation is open: one task at a time.
    fn busy(&self) -> bool {
        self.form.is_some() || self.removing.is_some()
    }
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// The settings' sections with this one put before About
/// (`super::show`'s hook).
pub(super) fn with_section(app: &App, sections: Vec<Section>) -> Vec<Section> {
    let sections = super::plugins::with_section(app, sections);
    placed(sections, section(app))
}

/// The section: a row with Add provider, then the list and its forms,
/// found by their words and the providers' names.
fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut section = Section::new(translated(locale, "Providers"));
    section.block(
        vec![
            translated(locale, "Language model providers"),
            translated(locale, DESCRIPTION),
            translated(locale, "Add provider"),
        ],
        header,
    );
    let mut keywords = vec![
        translated(locale, "Language model providers"),
        translated(locale, "API key"),
        translated(locale, "Endpoint"),
        translated(locale, "Local or OpenAI-compatible"),
    ];
    for kind in Kind::ALL {
        keywords.push(kind.label().into());
    }
    for provider in &app.settings.llm_providers {
        keywords.push(provider.name.clone().into());
    }
    section.block(keywords, draw);
    section
}

/// What the section's first row says.
const DESCRIPTION: &str = "Services Parlo's features can use, picked by name. API keys stay in your OS keyring, never in settings or logs.";

/// The section's first row: its title and description, with Add provider
/// beside them as other settings rows have their control, or under them in
/// a narrow column.
fn header(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    let title = gettext(locale, "Language model providers");
    let description = gettext(locale, DESCRIPTION);
    // `setting_row` keeps 260 points for its control.
    if ui.available_width() >= 260.0 + TEXT_MIN {
        widgets::setting_row(ui, &palette, &title, &description, |ui| add_button(ui, app));
    } else {
        wrapped(ui, &title, theme::medium(14.0), palette.text);
        wrapped(ui, &description, theme::regular(12.5), palette.secondary);
        ui.add_space(6.0);
        add_button(ui, app);
        ui.add_space(10.0);
    }
}

/// `sections` with `section` before About, or last without one.
fn placed(mut sections: Vec<Section>, section: Section) -> Vec<Section> {
    let at = sections
        .iter()
        .position(|section| section.title.source == "About")
        .unwrap_or(sections.len());
    sections.insert(at, section);
    sections
}

/// A wake for the keyring's thread: a repaint of this window.
fn waker(ui: &egui::Ui) -> impl Fn() + Send + 'static {
    let ctx = ui.ctx().clone();
    move || ctx.request_repaint()
}

/// The kind's name in the reader's language, owned, for [`Draft`].
fn label_for(locale: Locale) -> impl Fn(Kind) -> String {
    move |kind| kind_label(locale, kind).into_owned()
}

/// Add provider, beside the section's description. Off while a form or a
/// confirmation is open.
fn add_button(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    VIEW.with_borrow_mut(|view| {
        let response = ui
            .add_enabled_ui(!view.busy(), |ui| {
                theme::soft_button(
                    ui,
                    &palette,
                    Some(Icon::Plus),
                    &gettext(locale, "Add provider"),
                    false,
                )
            })
            .inner;
        if view.refocus == Some(Refocus::Add) {
            response.request_focus();
            view.refocus = None;
        }
        if response.clicked() {
            view.form = Some(Form {
                draft: Draft::new(label_for(locale)),
                focus: Some(Field::Kind),
                ..Form::default()
            });
        }
    });
}

fn draw(ui: &mut egui::Ui, app: &mut App) {
    VIEW.with_borrow_mut(|view| {
        // Settings was left since the last pass: start over, and let the
        // draft and its key go.
        let pass = ui.ctx().cumulative_pass_nr();
        if view.drawn != 0 && view.drawn + 1 < pass {
            *view = View::default();
        }
        view.drawn = pass.max(1);
        draw_view(ui, app, view);
    });
}

fn draw_view(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let palette = app.palette;
    let locale = app.locale;
    finish_saving(app, view);
    leftover_line(ui, app);
    let list = app.settings.llm_providers.clone();
    if list.is_empty() && view.form.is_none() {
        wrapped(
            ui,
            &gettext(
                locale,
                "No providers yet. You need an endpoint and, for online services, an API key.",
            ),
            theme::regular(12.5),
            palette.secondary,
        );
        ui.add_space(10.0);
    }
    for provider in &list {
        let editing_this = view
            .form
            .as_ref()
            .is_some_and(|form| form.editing.as_ref() == Some(&provider.id));
        if editing_this {
            form(ui, app, view);
        } else {
            provider_row(ui, app, view, provider);
        }
    }
    if view
        .form
        .as_ref()
        .is_some_and(|form| form.editing.is_none())
    {
        form(ui, app, view);
    }
}

/// Keys of removed providers the keyring did not let go, with Try again.
fn leftover_line(ui: &mut egui::Ui, app: &App) {
    let leftovers = keys::leftovers();
    if leftovers.is_empty() {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    status_line(
        ui,
        Icon::CircleAlert,
        &gettext(
            locale,
            "The API key of a removed provider is still in the OS keyring.",
        ),
        palette.danger,
    );
    if theme::soft_button(ui, &palette, None, &gettext(locale, "Try again"), false).clicked() {
        for id in leftovers {
            keys::delete_in_background(&id, true, waker(ui));
        }
    }
    ui.add_space(10.0);
}

/// Saves the pending provider once the keyring kept its key, or keeps the
/// form open with the error.
fn finish_saving(app: &mut App, view: &mut View) {
    let Some(form) = view.form.as_mut() else {
        return;
    };
    let Some(provider) = form.pending.clone() else {
        return;
    };
    match keys::status(&provider.id) {
        None | Some(Status::Saving | Status::Checking) => {}
        Some(Status::Failed(error)) => {
            form.pending = None;
            form.key_failed = Some(error);
            form.focus = Some(Field::Key);
            // Read again what the keyring holds now.
            keys::forget(&provider.id);
            app.announcer
                .say(Category::Error, error_text(app.locale, error));
        }
        Some(_) => file_saved(app, view, provider),
    }
}

/// Files `provider` in the settings and closes the form.
fn file_saved(app: &mut App, view: &mut View, provider: Provider) {
    let locale = app.locale;
    app.announcer.say(
        Category::Status,
        gettext(locale, "“{name}” saved.").replace("{name}", &provider.name),
    );
    view.refocus = Some(Refocus::Edit(provider.id.clone()));
    providers::upsert(&mut app.settings.llm_providers, provider);
    app.actions.push(Action::SettingsChanged);
    view.form = None;
}

/// The host of an origin, for the reader.
fn host(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, host)| host)
}

/// What a provider's key reads as, how it is coloured, and whether the
/// keyring may be read again.
fn key_line(
    locale: Locale,
    palette: &Palette,
    provider: &Provider,
) -> (Icon, String, egui::Color32, bool) {
    match keys::status(&provider.id) {
        None | Some(Status::Checking) => (
            Icon::Clock,
            gettext(locale, "Checking the OS keyring…").into_owned(),
            palette.secondary,
            false,
        ),
        Some(Status::Saving) => (
            Icon::Clock,
            gettext(locale, "Saving the API key…").into_owned(),
            palette.secondary,
            false,
        ),
        Some(Status::Saved { origin }) if origin == provider.origin() => (
            Icon::Lock,
            gettext(locale, "API key saved in the OS keyring.").into_owned(),
            palette.secondary,
            false,
        ),
        Some(Status::Saved { origin }) => (
            Icon::CircleAlert,
            gettext(
                locale,
                "API key saved for another endpoint ({host}). Edit to enter it again.",
            )
            .replace("{host}", host(&origin)),
            palette.danger,
            false,
        ),
        Some(Status::Absent) if provider.kind.needs_key() => (
            Icon::CircleAlert,
            gettext(locale, "No API key saved. Edit to add one.").into_owned(),
            palette.danger,
            false,
        ),
        Some(Status::Absent) => (
            Icon::LockOpen,
            gettext(locale, "No API key (optional for a local server).").into_owned(),
            palette.secondary,
            false,
        ),
        Some(Status::Failed(error)) => (
            Icon::CircleAlert,
            error_text(locale, error),
            palette.danger,
            true,
        ),
    }
}

/// Whether a provider's key needs the user: missing where one is needed,
/// or saved for another endpoint.
fn key_needed(provider: &Provider) -> bool {
    match keys::status(&provider.id) {
        Some(Status::Saved { origin }) => origin != provider.origin(),
        Some(Status::Absent) => provider.kind.needs_key(),
        _ => false,
    }
}

/// Least width of a provider's text beside its buttons.
const TEXT_MIN: f32 = 220.0;
/// Space between a provider's text and its buttons.
const ROW_GAP: f32 = 12.0;
/// Widest a form's fields grow, as the app lock form's.
const FIELD_WIDTH: f32 = 320.0;

/// One provider: its name, kind and endpoint, its key's state, and Edit and
/// Remove, or the confirmation that removes it.
fn provider_row(ui: &mut egui::Ui, app: &mut App, view: &mut View, provider: &Provider) {
    let locale = app.locale;
    keys::check_in_background(&provider.id, waker(ui));
    let removing = view.removing.as_ref() == Some(&provider.id);
    let edit = gettext(locale, "Edit");
    let remove = gettext(locale, "Remove");
    // Edit and Remove beside the text while it keeps a readable width,
    // under it otherwise.
    let buttons = theme::soft_button_width(ui, &edit, true)
        + theme::soft_button_width(ui, &remove, true)
        + ui.spacing().item_spacing.x;
    let full = ui.available_width();
    let beside = full - buttons - ROW_GAP >= TEXT_MIN;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(if beside {
                full - buttons - ROW_GAP
            } else {
                full
            });
            provider_text(ui, app, provider);
        });
        if beside && !removing {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                row_buttons(ui, app, view, provider, false);
            });
        }
    });
    if !beside && !removing {
        ui.add_space(4.0);
        ui.horizontal(|ui| row_buttons(ui, app, view, provider, true));
    }
    if removing {
        confirm_removal(ui, app, view, provider);
    }
    ui.add_space(10.0);
}

/// A provider's name, kind, endpoint, and its key's state.
fn provider_text(ui: &mut egui::Ui, app: &App, provider: &Provider) {
    let palette = app.palette;
    let locale = app.locale;
    wrapped(ui, &provider.name, theme::medium(14.0), palette.text);
    wrapped(
        ui,
        &kind_label(locale, provider.kind),
        theme::regular(12.5),
        palette.secondary,
    );
    wrapped(
        ui,
        &provider.endpoint,
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(2.0);
    let (icon, text, color, retry) = key_line(locale, &palette, provider);
    status_line(ui, icon, &text, color);
    if retry {
        let label = gettext(locale, "Check again");
        let response = theme::soft_button(ui, &palette, None, &label, false);
        name_for_reader(ui, &response, &label, &provider.name);
        if response.clicked() {
            keys::forget(&provider.id);
        }
    }
}

/// Gives a row's button the provider's name for a screen reader: every row
/// has the same buttons.
fn name_for_reader(ui: &egui::Ui, response: &egui::Response, label: &str, name: &str) {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            format!("{label}: {name}"),
        )
    });
}

/// Edit and Remove, left to right when `forward`, else in the reverse order
/// a right-to-left layout needs. Off while a form or a confirmation is
/// open.
fn row_buttons(ui: &mut egui::Ui, app: &App, view: &mut View, provider: &Provider, forward: bool) {
    let palette = app.palette;
    let locale = app.locale;
    let order = if forward {
        [true, false]
    } else {
        [false, true]
    };
    ui.add_enabled_ui(!view.busy(), |ui| {
        for is_edit in order {
            let (icon, label) = if is_edit {
                (Icon::Pencil, gettext(locale, "Edit"))
            } else {
                (Icon::Trash, gettext(locale, "Remove"))
            };
            let response = theme::soft_button(ui, &palette, Some(icon), &label, false);
            name_for_reader(ui, &response, &label, &provider.name);
            let mine = if is_edit {
                Refocus::Edit(provider.id.clone())
            } else {
                Refocus::Remove(provider.id.clone())
            };
            if view.refocus.as_ref() == Some(&mine) {
                response.request_focus();
                view.refocus = None;
            }
            if !response.clicked() {
                continue;
            }
            if is_edit {
                view.form = Some(Form {
                    editing: Some(provider.id.clone()),
                    draft: Draft::editing(provider),
                    // Straight to the key when that is what the row asks for.
                    focus: Some(if key_needed(provider) {
                        Field::Key
                    } else {
                        Field::Kind
                    }),
                    ..Form::default()
                });
            } else {
                view.removing = Some(provider.id.clone());
                view.focus_cancel = true;
            }
        }
    });
}

/// "Remove “name”?", with what goes with it, and Remove and Cancel.
fn confirm_removal(ui: &mut egui::Ui, app: &mut App, view: &mut View, provider: &Provider) {
    let palette = app.palette;
    let locale = app.locale;
    ui.add_space(8.0);
    wrapped(
        ui,
        &gettext(locale, "Remove “{name}”?").replace("{name}", &provider.name),
        theme::semibold(14.0),
        palette.text,
    );
    wrapped(
        ui,
        &gettext(
            locale,
            "Parlo also deletes its API key from the OS keyring. Features that use this provider stop working until you choose another.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let remove = crate::ui::dialogs::danger_button(ui, app, &gettext(locale, "Remove"));
        let cancel = theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false);
        if view.focus_cancel {
            cancel.request_focus();
            view.focus_cancel = false;
        }
        if remove.clicked() {
            app.settings
                .llm_providers
                .retain(|other| other.id != provider.id);
            app.actions.push(Action::SettingsChanged);
            keys::delete_in_background(&provider.id, true, waker(ui));
            app.announcer.say(
                Category::Status,
                gettext(locale, "“{name}” removed.").replace("{name}", &provider.name),
            );
            view.removing = None;
            view.refocus = Some(Refocus::Add);
        } else if cancel.clicked() {
            view.removing = None;
            view.refocus = Some(Refocus::Remove(provider.id.clone()));
        }
    });
}

/// A field's label, above it.
fn label(ui: &mut egui::Ui, palette: &Palette, text: &str) -> egui::Response {
    ui.add_space(6.0);
    ui.add(
        fork_text::label(
            ui,
            egui::RichText::new(text)
                .font(theme::medium(12.5))
                .color(palette.secondary),
        )
        .selectable(false),
    )
}

/// What shows under a field: a hint, a warning, or a problem.
enum Note {
    Hint(String),
    Warning(String),
    Problem(String),
}

/// Draws `note` under the field `field`, and gives it to a screen reader as
/// the field's description, marking the field invalid for a problem.
fn note(ui: &mut egui::Ui, palette: &Palette, field: egui::Id, note: Note) {
    let (text, invalid) = match &note {
        Note::Hint(text) | Note::Warning(text) => (text.clone(), false),
        Note::Problem(text) => (text.clone(), true),
    };
    match note {
        Note::Hint(text) => wrapped(ui, &text, theme::regular(12.5), palette.secondary),
        Note::Warning(text) => status_line(ui, Icon::CircleAlert, &text, palette.warning),
        Note::Problem(text) => status_line(ui, Icon::CircleAlert, &text, palette.danger),
    }
    ui.ctx().accesskit_node_builder(field, |node| {
        node.set_description(text);
        if invalid {
            node.set_invalid(egui::accesskit::Invalid::True);
        }
    });
}

/// The add or edit form.
fn form(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let palette = app.palette;
    let locale = app.locale;
    let Some(form) = view.form.as_mut() else {
        return;
    };
    let editing = form
        .editing
        .as_ref()
        .and_then(|id| providers::find(&app.settings, id))
        .cloned();
    let saved = match &editing {
        None => SavedKey::None,
        Some(provider) => match keys::status(&provider.id) {
            Some(Status::Saved { origin }) => SavedKey::For(origin == provider.origin()),
            Some(Status::Absent) => SavedKey::For(false),
            _ => SavedKey::Unknown,
        },
    };
    let busy = form.pending.is_some();
    let width = FIELD_WIDTH.min(ui.available_width());
    let mut submit = false;
    let ids = |field: Field| egui::Id::unique(("llm-provider-field", field as u8));
    ui.add_space(4.0);
    theme::text(
        ui,
        if editing.is_some() {
            gettext(locale, "Edit provider")
        } else {
            gettext(locale, "New provider")
        },
        theme::semibold(14.0),
        palette.text,
    );
    ui.add_enabled_ui(!busy, |ui| {
        ui.scope(|ui| {
            // Hints and problems wrap at the fields' width.
            ui.set_max_width(width);

            // Type.
            let kind_label_response = label(ui, &palette, &gettext(locale, "Type"));
            let selected = form.draft.kind;
            let combo = egui::ComboBox::from_id_salt(ids(Field::Kind))
                .selected_text(kind_label(locale, selected).into_owned())
                .width(width)
                .show_ui(ui, |ui| {
                    for kind in Kind::ALL {
                        if theme_option(ui, &palette, &kind_label(locale, kind), kind == selected)
                        {
                            form.draft.set_kind(kind, label_for(locale));
                        }
                    }
                });
            let combo = combo.response.labelled_by(kind_label_response.id);
            theme::reveal_focus(&combo);
            if form.focus == Some(Field::Kind) {
                combo.request_focus();
                form.focus = None;
            }

            // Name.
            let name_label = label(ui, &palette, &gettext(locale, "Name"));
            submit |= enter_on(ui, ids(Field::Name));
            let name = ui
                .add(
                    egui::TextEdit::singleline(&mut form.draft.name)
                        .id(ids(Field::Name))
                        .fork_hint(ui, gettext(locale, "For example: OpenRouter (work)").into_owned())
                        .font(theme::regular(13.0))
                        .desired_width(width),
                )
                .labelled_by(name_label.id);
            focus_if(form, Field::Name, &name);
            if let Some(problem) = form.problems.and_then(|p| p.name) {
                note(
                    ui,
                    &palette,
                    name.id,
                    Note::Problem(error_text(locale, problem)),
                );
            }

            // Endpoint.
            let endpoint_label = label(ui, &palette, &gettext(locale, "Endpoint"));
            submit |= enter_on(ui, ids(Field::Endpoint));
            let endpoint = ui
                .add(
                    egui::TextEdit::singleline(&mut form.draft.endpoint)
                        .id(ids(Field::Endpoint))
                        .fork_hint(ui, form.draft.kind.default_endpoint())
                        .font(theme::regular(13.0))
                        .desired_width(width),
                )
                .labelled_by(endpoint_label.id);
            focus_if(form, Field::Endpoint, &endpoint);
            let endpoint_note = match form.problems.and_then(|p| p.endpoint) {
                Some(problem) => Note::Problem(error_text(locale, problem)),
                None => Note::Hint(
                    gettext(
                        locale,
                        "The OpenAI-compatible base URL. Use https://, or http:// for a local server.",
                    )
                    .into_owned(),
                ),
            };
            note(ui, &palette, endpoint.id, endpoint_note);

            // API key.
            let key_label = label(ui, &palette, &gettext(locale, "API key"));
            submit |= enter_on(ui, ids(Field::Key));
            let moved = editing
                .as_ref()
                .is_some_and(|old| providers::moved(old, &form.draft));
            let placeholder = if form.draft.kind.needs_key() {
                gettext(locale, "Paste the API key")
            } else {
                gettext(locale, "Optional for a local server")
            };
            let mut typed = std::mem::take(&mut *form.draft.key);
            let key = ui
                .add(
                    egui::TextEdit::singleline(&mut typed)
                        .id(ids(Field::Key))
                        .password(true)
                        .fork_hint(ui, placeholder.into_owned())
                        .font(theme::regular(13.0))
                        .desired_width(width),
                )
                .labelled_by(key_label.id);
            form.draft.key = Zeroizing::new(typed);
            focus_if(form, Field::Key, &key);
            let had_key = saved == SavedKey::For(true);
            let key_note = if let Some(error) = form.key_failed {
                Note::Problem(error_text(locale, error))
            } else if let Some(problem) = form.problems.and_then(|p| p.key) {
                Note::Problem(error_text(locale, problem))
            } else if moved && had_key && form.draft.key.trim().is_empty() {
                Note::Warning(
                    if form.draft.kind.needs_key() {
                        gettext(
                            locale,
                            "New endpoint: enter its API key. The saved key is not sent to it.",
                        )
                    } else {
                        gettext(locale, "New endpoint: the saved API key will be deleted.")
                    }
                    .into_owned(),
                )
            } else if had_key && !moved {
                Note::Hint(
                    gettext(
                        locale,
                        "A key is saved for this endpoint. Leave this empty to keep it, or paste a new one to replace it.",
                    )
                    .into_owned(),
                )
            } else {
                Note::Hint(
                    gettext(
                        locale,
                        "Kept in your OS keyring for this endpoint only, and never shown again.",
                    )
                    .into_owned(),
                )
            };
            note(ui, &palette, key.id, key_note);
        });
    });
    // Problems already shown follow the fields as they change.
    if form.problems.is_some() {
        form.problems = Some(providers::validate(
            &form.draft,
            editing.as_ref(),
            &app.settings.llm_providers,
            saved,
        ));
    }
    ui.add_space(10.0);
    let mut cancel = false;
    ui.horizontal(|ui| {
        submit |= ui
            .add_enabled_ui(!busy, |ui| {
                theme::pill_button(ui, &palette, &gettext(locale, "Save"), true)
            })
            .inner
            .clicked();
        if busy {
            let saving = gettext(locale, "Saving the API key…");
            let spinner = theme::spinner(ui, 16.0, palette.accent);
            spinner.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, saving.as_ref())
            });
            wrapped(ui, &saving, theme::regular(12.5), palette.secondary);
        } else {
            cancel = theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked();
        }
    });
    ui.add_space(10.0);
    if cancel {
        view.refocus = Some(match form.editing.clone() {
            Some(id) => Refocus::Edit(id),
            None => Refocus::Add,
        });
        view.form = None;
        return;
    }
    if submit
        && !busy
        && let Some(done) = save(ui, app, form, editing.as_ref(), saved)
    {
        file_saved(app, view, done);
    }
}

/// Requests focus for `response` when the form asks for `field`.
fn focus_if(form: &mut Form, field: Field, response: &egui::Response) {
    if form.focus == Some(field) {
        response.request_focus();
        form.focus = None;
    }
}

/// Whether Enter was pressed in the field `id`. Taken before the field is
/// drawn, which would give its focus up on Enter.
fn enter_on(ui: &egui::Ui, id: egui::Id) -> bool {
    ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
}

/// Checks the form. Valid, it saves the key first when one was typed (the
/// provider is filed once the keyring kept it, by [`finish_saving`]), or
/// returns the provider to file now, its saved key kept or removed.
fn save(
    ui: &egui::Ui,
    app: &mut App,
    form: &mut Form,
    editing: Option<&Provider>,
    saved: SavedKey,
) -> Option<Provider> {
    let problems = providers::validate(&form.draft, editing, &app.settings.llm_providers, saved);
    form.problems = Some(problems);
    form.key_failed = None;
    if !problems.is_empty() {
        let first = [
            (Field::Name, problems.name),
            (Field::Endpoint, problems.endpoint),
            (Field::Key, problems.key),
        ]
        .into_iter()
        .find_map(|(field, problem)| problem.map(|problem| (field, problem)));
        if let Some((field, problem)) = first {
            form.focus = Some(field);
            app.announcer
                .say(Category::Error, error_text(app.locale, problem));
        }
        return None;
    }
    let (provider, change) = providers::apply(&form.draft, editing);
    match change {
        KeyChange::Save => {
            keys::save_in_background(
                &provider.id,
                provider.origin(),
                std::mem::take(&mut form.draft.key),
                waker(ui),
            );
            form.pending = Some(provider);
            None
        }
        KeyChange::Remove => {
            keys::delete_in_background(&provider.id, false, waker(ui));
            Some(provider)
        }
        KeyChange::Keep => Some(provider),
    }
}

/// Text wrapped to the width at hand, emoji included, and read out as a
/// label.
fn wrapped(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: egui::Color32) {
    let width = ui.available_width().max(1.0);
    let galley = widgets::line(ui, text, font, color, width, usize::MAX);
    let (rect, response) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        galley.paint(ui, rect.min, color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// An icon and wrapped text beside it.
fn status_line(ui: &mut egui::Ui, icon: Icon, text: &str, color: egui::Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        theme::icon(ui, icon, 14.0, color);
        ui.vertical(|ui| wrapped(ui, text, theme::regular(12.5), color));
    });
}

/// Parlo (fork): the demo's providers (`--demo-page` parts starting with
/// `llm-providers`), on the Settings page searched down to this section.
/// Keys live in memory, never in the OS keyring.
///
/// - `llm-providers-empty`: no provider yet;
/// - `llm-providers`: three providers, one key saved, one optional, one
///   saved for another endpoint;
/// - `llm-providers-add`: the add form;
/// - `llm-providers-edit`: the edit form of the first provider;
/// - `llm-providers-moved`: that form with the endpoint changed;
/// - `llm-providers-invalid`: the add form saved with problems;
/// - `llm-providers-remove`: the removal of the first provider;
/// - any of them ending in `-pt`: in Brazilian Portuguese.
#[cfg(any(test, feature = "demo"))]
pub fn demo(app: &mut App, part: &str) {
    keys::use_memory_store();
    let part = match part.strip_suffix("-pt") {
        Some(rest) => {
            app.locale = Locale::PortugueseBrazil;
            rest
        }
        None => part,
    };
    let locale = app.locale;
    app.page = crate::model::Page::Settings;
    app.settings_search = gettext(locale, "Providers").into_owned();
    let mut list = providers::demo_providers();
    match part {
        "llm-providers-empty" => list.clear(),
        // Room for the whole form.
        "llm-providers-add" | "llm-providers-invalid" => list.truncate(1),
        _ => {}
    }
    for (index, provider) in list.iter().enumerate() {
        let status = match index {
            0 => Status::Saved {
                origin: provider.origin(),
            },
            1 => Status::Absent,
            _ => Status::Saved {
                origin: "https://generativelanguage.googleapis.com".into(),
            },
        };
        keys::set_status_for_demo(&provider.id, Some(status));
    }
    let first = list.first().cloned();
    app.settings.llm_providers = list;
    VIEW.with_borrow_mut(|view| {
        *view = View::default();
        match part {
            "llm-providers-add" => {
                view.form = Some(Form {
                    draft: Draft::new(label_for(locale)),
                    ..Form::default()
                });
            }
            "llm-providers-edit" | "llm-providers-moved" => {
                if let Some(first) = &first {
                    let mut draft = Draft::editing(first);
                    if part == "llm-providers-moved" {
                        draft.endpoint = "https://gateway.example.com/openrouter/v1".into();
                    }
                    view.form = Some(Form {
                        editing: Some(first.id.clone()),
                        draft,
                        ..Form::default()
                    });
                }
            }
            "llm-providers-invalid" => {
                let mut draft = Draft::new(label_for(locale));
                draft.name = "openrouter (WORK)".into();
                draft.endpoint = "http://llm.example.com/v1".into();
                let problems =
                    providers::validate(&draft, None, &app.settings.llm_providers, SavedKey::None);
                view.form = Some(Form {
                    draft,
                    problems: Some(problems),
                    ..Form::default()
                });
            }
            "llm-providers-remove" => view.removing = first.map(|first| first.id),
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_section_sits_before_about() {
        let sections = vec![
            Section::new("Appearance".into()),
            Section::new("About".into()),
        ];
        let sections = placed(sections, Section::new("Providers".into()));
        let titles: Vec<_> = sections
            .iter()
            .map(|section| section.title.source.to_string())
            .collect();
        assert_eq!(titles, ["Appearance", "Providers", "About"]);
        assert_eq!(
            placed(Vec::new(), Section::new("Providers".into())).len(),
            1
        );
    }

    #[test]
    fn an_origin_reads_as_its_host() {
        assert_eq!(
            host("https://generativelanguage.googleapis.com"),
            "generativelanguage.googleapis.com"
        );
        assert_eq!(host("localhost:1"), "localhost:1");
    }
}
