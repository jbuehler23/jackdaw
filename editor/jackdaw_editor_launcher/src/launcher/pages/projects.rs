//! The Projects page: recent projects with the editor each opens with.

use bevy::feathers::controls::{
    ButtonVariant, FeathersMenu, FeathersMenuButton, FeathersMenuItem, FeathersMenuPopup,
};
use bevy::feathers::theme::ThemedText;
use bevy::input_focus::tab_navigation::TabGroup;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::text::{FontSize, FontSourceTemplate};
use bevy::ui_widgets::Button;
use jackdaw_feathers::button::ButtonOperatorCall;
use jackdaw_feathers::icons::{Icon, font_paths};
use jackdaw_feathers::tokens;
use jackdaw_releases::Channel;

use super::super::model::{ProjectEntry, ProjectFilter, filter_projects};
use super::super::ui::{self, Tone};
use super::super::{Launcher, LauncherField, ProjectListView};
use super::TextSlot;
use crate::launcher::prepared_build::{PreparedBuildState, PreparedProgress, last_lines};
use crate::project_select::PreflightState;
use jackdaw_editor_core::preflight::CheckStatus;

#[derive(Component, Default, Clone)]
pub struct ProjectListRegion;

#[derive(Component, Default, Clone)]
pub struct EnvironmentRegion;

/// A project row, by its folder, for tests and synthetic clicks.
#[derive(Component, Default, Clone, Debug)]
pub struct ProjectRow(pub std::path::PathBuf);

const OPENED_WIDTH: f32 = 110.0;
const EDITOR_WIDTH: f32 = 220.0;

fn call(id: &'static str, path: &std::path::Path) -> ButtonOperatorCall {
    ButtonOperatorCall::new(id).with_param("path", path.to_string_lossy().into_owned())
}

pub fn page() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            flex_direction: FlexDirection::Column,
            row_gap: px(12),
            padding: UiRect::axes(px(20), px(16)),
        }
        Children [
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node { flex_grow: 1.0 }
                Text("Projects")
                TextFont { font_size: tokens::TEXT_SIZE_LG }
                TextColor(tokens::TEXT_PRIMARY)
                --
                @{ui::dim("Filter")}
                --
                Node { width: px(240) }
                TextSlot {
                    field: LauncherField::ProjectQuery,
                    placeholder: "Filter projects",
                }
                --
                @{ui::button("Add", ButtonOperatorCall::new("launcher.add_project"), ButtonVariant::Normal)}
                --
                @{ui::button("New project", ButtonOperatorCall::new("launcher.new_project"), ButtonVariant::Primary)}
            ]
            --
            ProjectListRegion
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
            }
            --
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                flex_wrap: FlexWrap::Wrap,
                row_gap: px(6),
            }
            Children [
                @{ui::dim("Start")}
                --
                @{ui::button("New game", ButtonOperatorCall::new("launcher.new_project").with_param("template", "3d"), ButtonVariant::Normal)}
                --
                @{ui::button("New extension", ButtonOperatorCall::new("launcher.new_project").with_param("template", "extension"), ButtonVariant::Normal)}
                --
                @{ui::button("Import Bevy project", ButtonOperatorCall::new("launcher.import_project"), ButtonVariant::Normal)}
                --
                @{ui::button("Open folder...", ButtonOperatorCall::new("launcher.open_folder"), ButtonVariant::Normal)}
            ]
            --
            EnvironmentRegion
            Node { flex_direction: FlexDirection::Column }
            --
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
            }
            Children [
                PreparedBuildRegion
                Node { flex_direction: FlexDirection::Column }
                --
                jackdaw_editor_core::sdk_setup::SdkStatusRow
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
            ]
        ]
    }
}

/// Where the prepared Bevy build's line goes, above the SDK's in the setup
/// row.
#[derive(Component, Default, Clone)]
pub struct PreparedBuildRegion;

/// The prepared Bevy build's unit count, updated as the build runs.
#[derive(Component, Default, Clone)]
pub struct PreparedBuildCount;

/// Where the prepared Bevy build's progress bar goes.
#[derive(Component, Default, Clone)]
pub struct PreparedBuildBarSlot;

const COUNT_WIDTH: f32 = 150.0;
const BAR_WIDTH: f32 = 140.0;

/// How a prepared build line asks for attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowLook {
    Quiet,
    Working,
    Normal,
    Problem,
}

/// What the prepared Bevy build's line says for one state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedRow {
    pub look: RowLook,
    pub headline: String,
    /// Whether the count and the progress bar are shown.
    pub progress: bool,
    /// Each button's caption and the operator it calls.
    pub actions: Vec<(&'static str, &'static str)>,
    /// Whether a quiet Remove sits at the far end.
    pub remove: bool,
    pub details: Vec<String>,
}

const PAUSE: (&str, &str) = ("Pause", "launcher.prepared_build_pause");
const RESUME: (&str, &str) = ("Resume", "launcher.prepared_build_resume");
const RETRY: (&str, &str) = ("Retry", "launcher.prepared_build_retry");

fn sentence(reason: &str) -> &str {
    reason.trim().trim_end_matches('.')
}

/// What the launcher knows about the prepared Bevy build beyond its state.
#[derive(Clone, Copy, Debug, Default)]
pub struct RowExtras<'a> {
    /// A failed environment check, which holds a build that has not
    /// started.
    pub blocked: Option<&'a str>,
    /// Why it runs again.
    pub rebuild_reason: Option<&'a str>,
    /// A line about a removal that did not happen.
    pub notice: Option<&'a str>,
}

/// The prepared Bevy build's line, or `None` when there is nothing to say.
pub fn prepared_row(
    state: &PreparedBuildState,
    progress: &PreparedProgress,
    extras: RowExtras<'_>,
) -> Option<PreparedRow> {
    let held = matches!(
        state,
        PreparedBuildState::Missing | PreparedBuildState::Paused | PreparedBuildState::Stale { .. }
    );
    let mut row = if held && let Some(reason) = extras.blocked {
        not_applicable(reason, false)
    } else {
        state_row(state, progress, extras.rebuild_reason)?
    };
    row.details.extend(extras.notice.map(str::to_string));
    Some(row)
}

fn state_row(
    state: &PreparedBuildState,
    progress: &PreparedProgress,
    rebuild_reason: Option<&str>,
) -> Option<PreparedRow> {
    let row = match state {
        PreparedBuildState::Unknown => return None,
        PreparedBuildState::Missing => PreparedRow {
            look: RowLook::Normal,
            headline: "Bevy is not prepared for new projects yet, so a new project's first \
                       build compiles it."
                .to_string(),
            progress: false,
            actions: vec![("Prepare Bevy", RESUME.1)],
            remove: false,
            details: Vec::new(),
        },
        PreparedBuildState::Building => PreparedRow {
            look: RowLook::Working,
            headline: "Preparing Bevy for this editor. This happens once and takes ten to \
                       twenty minutes."
                .to_string(),
            progress: true,
            actions: vec![PAUSE],
            remove: false,
            details: rebuild_reason
                .map(|reason| format!("Preparing again: {}.", sentence(reason)))
                .into_iter()
                .collect(),
        },
        PreparedBuildState::Waiting => PreparedRow {
            look: RowLook::Working,
            headline: "Preparing Bevy waits for another use of the prepared build to finish."
                .to_string(),
            progress: false,
            actions: vec![PAUSE],
            remove: false,
            details: Vec::new(),
        },
        PreparedBuildState::Paused => PreparedRow {
            look: RowLook::Normal,
            headline: "Preparing Bevy is paused. New projects compile Bevy on their first \
                       build until it finishes."
                .to_string(),
            progress: progress.total.is_some(),
            actions: vec![RESUME],
            remove: false,
            details: Vec::new(),
        },
        PreparedBuildState::Ready { size } => PreparedRow {
            look: RowLook::Quiet,
            headline: format!(
                "Bevy is prepared for new projects ({})",
                jackdaw_project_build::warm::human_bytes(*size)
            ),
            progress: false,
            actions: Vec::new(),
            remove: true,
            details: Vec::new(),
        },
        PreparedBuildState::Failed { error, log } => {
            let mut actions = vec![RETRY];
            if log.is_some() {
                actions.push(("Open log", "launcher.prepared_build_log"));
            }
            PreparedRow {
                look: RowLook::Problem,
                headline: "Preparing Bevy failed. New projects compile Bevy on their first \
                           build."
                    .to_string(),
                progress: false,
                actions,
                remove: true,
                details: last_lines(error),
            }
        }
        PreparedBuildState::Stale { reason } => PreparedRow {
            look: RowLook::Normal,
            headline: format!(
                "The prepared Bevy build is out of date: {}.",
                sentence(reason)
            ),
            progress: false,
            actions: vec![("Prepare again", RESUME.1)],
            remove: false,
            details: Vec::new(),
        },
        PreparedBuildState::Unusable => PreparedRow {
            remove: true,
            ..not_applicable(
                "this cargo version lays out its build folder differently, so the prepared \
                 build cannot be used",
                false,
            )
        },
        PreparedBuildState::NotApplicable { reason } => not_applicable(reason, true),
    };
    Some(row)
}

fn not_applicable(reason: &str, retry: bool) -> PreparedRow {
    PreparedRow {
        look: RowLook::Normal,
        headline: format!(
            "Bevy cannot be prepared for new projects: {}.",
            sentence(reason)
        ),
        progress: false,
        actions: if retry { vec![RETRY] } else { Vec::new() },
        remove: false,
        details: Vec::new(),
    }
}

/// The prepared Bevy build's line.
pub fn prepared_build(row: &PreparedRow, count: String) -> impl Scene {
    let (glyph, color) = match row.look {
        RowLook::Quiet => (Icon::CircleCheck, tokens::TEXT_SUBTLE),
        RowLook::Working => (Icon::Loader, tokens::TEXT_SECONDARY),
        RowLook::Normal => (Icon::Info, tokens::TEXT_SECONDARY),
        RowLook::Problem => (Icon::CircleAlert, tokens::TEXT_ERROR),
    };
    let progress: ui::Scenes = if row.progress {
        vec![
            ui::boxed(bsn! {
                Node {
                    width: px(COUNT_WIDTH),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::End,
                }
                Pickable::IGNORE
                Children [
                    PreparedBuildCount
                    Text(count)
                    TextFont { font_size: tokens::TEXT_SIZE_SM }
                    TextColor(tokens::TEXT_SECONDARY)
                    Pickable::IGNORE
                ]
            }),
            ui::boxed(bsn! {
                PreparedBuildBarSlot
                Node { width: px(BAR_WIDTH), flex_shrink: 0.0 }
                Pickable::IGNORE
            }),
        ]
    } else {
        Vec::new()
    };
    let actions: ui::Scenes = row
        .actions
        .iter()
        .map(|(caption, id)| {
            ui::boxed(ui::button(
                *caption,
                ButtonOperatorCall::new(*id),
                ButtonVariant::Normal,
            ))
        })
        .collect();
    let remove: ui::Scenes = if row.remove {
        vec![ui::boxed(ui::button(
            "Remove",
            ButtonOperatorCall::new("launcher.prepared_build_clear"),
            ButtonVariant::Plain,
        ))]
    } else {
        Vec::new()
    };
    let details: ui::Scenes = row
        .details
        .iter()
        .map(|detail| {
            ui::boxed(bsn! {
                Node { margin: UiRect::left(px(22)) }
                Children [ @{ui::note(detail.clone(), tokens::TEXT_SECONDARY)} ]
            })
        })
        .collect();
    let headline = row.headline.clone();
    bsn! {
        Node {
            flex_direction: FlexDirection::Column,
            row_gap: px(4),
        }
        Children [
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                min_height: px(28),
            }
            Children [
                @{ui::icon(glyph, tokens::TEXT_SIZE_SM_PX, color)}
                --
                @{ui::fill(ui::boxed(ui::note(headline, color)))}
                --
                {progress}
                --
                {actions}
                --
                {remove}
            ]
            --
            {details}
        ]
    }
}

/// The filter buttons, the column headings and the rows.
pub fn list(launcher: &Launcher, view: &ProjectListView) -> impl Scene {
    let filters: Vec<_> = ProjectFilter::ALL
        .into_iter()
        .map(|filter| {
            ui::filter_button(
                filter.label(),
                filter == view.filter,
                ButtonOperatorCall::new("launcher.project_filter")
                    .with_param("filter", filter.id()),
            )
        })
        .collect();
    let shown = filter_projects(&launcher.projects, view.filter, &view.query);
    let rows: ui::Scenes = if launcher.projects.is_empty() {
        vec![ui::boxed(empty_state(
            "No projects yet. Start a new game or extension, or add a project you already have.",
        ))]
    } else if shown.is_empty() {
        vec![ui::boxed(empty_state("No project matches the filter."))]
    } else {
        shown
            .into_iter()
            .map(|entry| ui::boxed(project_row(entry, launcher)))
            .collect()
    };
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            flex_direction: FlexDirection::Column,
            row_gap: px(8),
        }
        Children [
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                @{ui::dim("Show")}
                --
                {filters}
                --
                @{ui::spacer()}
                --
                @{ui::dim("Sorted by last opened")}
            ]
            --
            Node {
                flex_direction: FlexDirection::Row,
                column_gap: px(10),
                padding: UiRect::horizontal(px(10)),
            }
            Children [
                Node { width: px(28) }
                --
                Node { flex_grow: 1.0 } Children [ @{ui::dim("Name")} ]
                --
                Node { width: px(OPENED_WIDTH) } Children [ @{ui::dim("Opened")} ]
                --
                Node { width: px(EDITOR_WIDTH) } Children [ @{ui::dim("Editor")} ]
                --
                Node { width: px(28) }
            ]
            --
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(2),
                overflow: Overflow::scroll_y(),
            }
            ScrollPosition::default()
            bevy::ui_widgets::ScrollArea
            Hovered::default()
            Children [ {rows} ]
        ]
    }
}

fn empty_state(message: &'static str) -> impl Scene {
    bsn! {
        Node {
            padding: UiRect::all(px(16)),
            justify_content: JustifyContent::Center,
        }
        Children [ @{ui::secondary(message)} ]
    }
}

fn opened_label(entry: &ProjectEntry) -> String {
    entry
        .last_opened
        .as_deref()
        .and_then(jackdaw_editor_core::timestamps::relative_to_now)
        .unwrap_or_default()
}

fn project_row(entry: &ProjectEntry, launcher: &Launcher) -> impl Scene {
    let path = entry.path.clone();
    let name = entry.name.clone();
    let opened = opened_label(entry);
    let folder_color = if entry.folder_missing || entry.needs_editor() {
        tokens::TEXT_SUBTLE
    } else {
        tokens::TEXT_ACCENT
    };
    let name_color = if entry.folder_missing {
        tokens::TEXT_SECONDARY
    } else {
        tokens::TEXT_PRIMARY
    };
    let details = row_details(entry);
    let path_line = if entry.folder_missing {
        format!("{} - folder missing", display_path(&entry.path))
    } else {
        display_path(&entry.path)
    };
    let chips_line: Box<dyn SceneList> = if details.is_empty() {
        Box::new(bsn_list! {})
    } else {
        ui::boxed(bsn! {
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(6),
                row_gap: px(4),
                min_width: px(0),
            }
            Pickable::IGNORE
            Children [ {details} ]
        })
    };
    let action: Box<dyn SceneList> = if entry.folder_missing {
        ui::boxed(ui::button(
            "Remove from list",
            call("launcher.remove_project", &path),
            ButtonVariant::Normal,
        ))
    } else {
        ui::boxed(ui::picker_button(
            entry.editor_chip(&launcher.running),
            call("launcher.open_with", &path),
        ))
    };
    let menu: Box<dyn SceneList> = if entry.folder_missing {
        ui::boxed(bsn! { Node { width: px(28) } })
    } else {
        ui::boxed(row_menu(entry))
    };
    let open = call("launcher.open_project", &path);
    let folder_glyph = String::from(Icon::Folder.unicode());
    bsn! {
        ProjectRow({path})
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(10),
            padding: UiRect::axes(px(10), px(8)),
            border_radius: BorderRadius::all(px(4)),
            flex_shrink: 0.0,
        }
        BackgroundColor(Color::NONE)
        Button
        Hovered::default()
        ~{open}
        on(|over: On<PointerOver>, mut backgrounds: Query<&mut BackgroundColor>| {
            if let Ok(mut background) = backgrounds.get_mut(over.event_target()) {
                background.0 = tokens::ELEVATED_BG;
            }
        })
        on(|out: On<PointerOut>, mut backgrounds: Query<&mut BackgroundColor>| {
            if let Ok(mut background) = backgrounds.get_mut(out.event_target()) {
                background.0 = Color::NONE;
            }
        })
        Children [
            Node { width: px(28), justify_content: JustifyContent::Center }
            Text(folder_glyph)
            TextFont {
                font: FontSourceTemplate::Handle(font_paths::LUCIDE),
                font_size: FontSize::Px(18.0),
            }
            TextColor(folder_color)
            Pickable::IGNORE
            --
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
            }
            Pickable::IGNORE
            Children [
                @{ui::text(name, tokens::TEXT_SIZE, name_color)}
                --
                @{ui::path_text(path_line)}
                --
                {chips_line}
            ]
            --
            Node { width: px(OPENED_WIDTH) }
            Pickable::IGNORE
            Children [ @{ui::dim(opened)} ]
            --
            Node { width: px(EDITOR_WIDTH), flex_direction: FlexDirection::Column }
            Children [ {action} ]
            --
            {menu}
        ]
    }
}

/// The chips under a project's path.
fn row_details(entry: &ProjectEntry) -> ui::Scenes {
    let mut details: ui::Scenes = Vec::new();
    if entry.folder_missing {
        return details;
    }
    if entry.channel == Channel::BleedingEdge {
        details.push(ui::boxed(ui::chip("Bleeding Edge", Tone::Caution)));
        if let Some(rev) = &entry.bevy_rev {
            details.push(ui::boxed(ui::path_text(format!(
                "bevy@{}",
                rev.get(..7).unwrap_or(rev)
            ))));
        }
    }
    if entry.is_extension {
        details.push(ui::boxed(ui::chip("Extension", Tone::Neutral)));
    }
    for module in &entry.modules {
        details.push(ui::boxed(ui::chip(module.clone(), Tone::Neutral)));
    }
    if entry.extensions > 0 {
        let noun = if entry.extensions == 1 {
            "extension"
        } else {
            "extensions"
        };
        details.push(ui::boxed(ui::chip(
            format!("{} {noun}", entry.extensions),
            Tone::Neutral,
        )));
    }
    if let Some(missing) = entry.missing_label() {
        details.push(ui::boxed(ui::chip(missing, Tone::Warning)));
    }
    details
}

/// A path with the home directory written as `~`.
pub fn display_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match dirs::home_dir() {
        Some(home) if path.starts_with(&home) => {
            let rest = path.strip_prefix(&home).unwrap_or(path);
            format!("~/{}", rest.to_string_lossy())
        }
        _ => text,
    }
}

fn menu_item(caption: &'static str, call: ButtonOperatorCall) -> impl Scene {
    bsn! {
        @FeathersMenuItem {
            @caption: bsn! { Text(caption) ThemedText },
        }
        ~{call}
    }
}

fn row_menu(entry: &ProjectEntry) -> impl Scene {
    let path = entry.path.clone();
    bsn! {
        @FeathersMenu
        Node { width: px(28) }
        Children [
            @FeathersMenuButton {
                @caption: bsn! { @{ui::button_glyph(Icon::Ellipsis)} },
                @arrow: false,
            }
            --
            @FeathersMenuPopup
            ~{TabGroup::modal()}
            ~{ui::end_aligned_popover()}
            Node { min_width: px(200) }
            Children [
                @{menu_item("Open", call("launcher.open_project", &path))}
                --
                @{menu_item("Open with...", call("launcher.open_with", &path))}
                --
                @{menu_item("Extensions and plugins", call("launcher.extensions", &path))}
                --
                @{menu_item("Show in files", call("launcher.reveal_project", &path))}
                --
                @{menu_item("Remove from list", call("launcher.remove_project", &path))}
            ]
        ]
    }
}

/// The environment checks as chips, with a pointer to Doctor.
pub fn environment(launcher: &Launcher, preflight: &PreflightState) -> impl Scene {
    let mut chips: ui::Scenes = Vec::new();
    if preflight.results.is_empty() {
        chips.push(ui::boxed(ui::chip("Checking", Tone::Neutral)));
    }
    for result in &preflight.results {
        let tone = match result.status {
            CheckStatus::Ok => Tone::Success,
            CheckStatus::Warn => Tone::Caution,
            CheckStatus::Fail => Tone::Warning,
        };
        chips.push(ui::boxed(ui::chip(result.label.clone(), tone)));
    }
    if let Some(update) = launcher.update_available() {
        chips.push(ui::boxed(ui::chip(
            format!("jackdaw {update} available"),
            Tone::Accent,
        )));
    }
    bsn! {
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(8),
            row_gap: px(6),
            padding: UiRect::axes(px(10), px(8)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(tokens::WINDOW_BG)
        Children [
            @{ui::dim("Environment")}
            --
            {chips}
            --
            @{ui::spacer()}
            --
            @{ui::button("Doctor", ButtonOperatorCall::new("launcher.doctor"), ButtonVariant::Plain)}
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: PreparedBuildState) -> PreparedRow {
        prepared_row(&state, &PreparedProgress::default(), RowExtras::default()).unwrap()
    }

    #[test]
    fn nothing_is_said_before_the_build_is_looked_at() {
        assert_eq!(
            prepared_row(
                &PreparedBuildState::Unknown,
                &PreparedProgress::default(),
                RowExtras::default()
            ),
            None
        );
    }

    #[test]
    fn a_missing_build_offers_to_prepare_it() {
        let row = row(PreparedBuildState::Missing);
        assert_eq!(
            row.headline,
            "Bevy is not prepared for new projects yet, so a new project's first build compiles it."
        );
        assert_eq!(
            row.actions,
            [("Prepare Bevy", "launcher.prepared_build_resume")]
        );
    }

    #[test]
    fn a_running_build_shows_progress_a_pause_and_why_it_runs_again() {
        let row = prepared_row(
            &PreparedBuildState::Building,
            &PreparedProgress::default(),
            RowExtras {
                rebuild_reason: Some("it was made with rustc 1.99.0, and rustc 1.100.1 builds now"),
                ..RowExtras::default()
            },
        )
        .unwrap();
        assert_eq!(
            row.headline,
            "Preparing Bevy for this editor. This happens once and takes ten to twenty minutes."
        );
        assert!(row.progress);
        assert_eq!(row.actions, [("Pause", "launcher.prepared_build_pause")]);
        assert_eq!(
            row.details,
            ["Preparing again: it was made with rustc 1.99.0, and rustc 1.100.1 builds now."]
        );
        assert_eq!(row.look, RowLook::Working);
    }

    #[test]
    fn a_build_waiting_for_the_set_can_still_be_paused() {
        let row = row(PreparedBuildState::Waiting);
        assert_eq!(
            row.headline,
            "Preparing Bevy waits for another use of the prepared build to finish."
        );
        assert_eq!(row.actions, [("Pause", "launcher.prepared_build_pause")]);
    }

    #[test]
    fn a_paused_build_offers_resume_and_keeps_its_count_once_known() {
        let row = row(PreparedBuildState::Paused);
        assert_eq!(
            row.headline,
            "Preparing Bevy is paused. New projects compile Bevy on their first build until it \
             finishes."
        );
        assert_eq!(row.actions, [("Resume", "launcher.prepared_build_resume")]);
        assert!(!row.progress);
        let counted = prepared_row(
            &PreparedBuildState::Paused,
            &PreparedProgress {
                done: 212,
                total: Some(523),
                phase: None,
                minutes: 3,
            },
            RowExtras::default(),
        )
        .unwrap();
        assert!(counted.progress);
    }

    #[test]
    fn a_ready_build_is_one_quiet_line_with_its_size() {
        let row = row(PreparedBuildState::Ready {
            size: 8_500_000_000,
        });
        assert_eq!(row.headline, "Bevy is prepared for new projects (8.5 GB)");
        assert_eq!(row.look, RowLook::Quiet);
        assert!(row.actions.is_empty() && row.details.is_empty() && !row.progress);
        assert!(row.remove, "a quiet Remove sits at the end");
    }

    #[test]
    fn a_failed_build_shows_the_errors_last_lines_a_retry_and_its_log() {
        let row = row(PreparedBuildState::Failed {
            error: "error: linking failed\nnote: one\nnote: two\nnote: three\nnote: four".into(),
            log: Some(std::path::PathBuf::from("/data/warm/key/warm.log")),
        });
        assert_eq!(
            row.headline,
            "Preparing Bevy failed. New projects compile Bevy on their first build."
        );
        assert_eq!(
            row.actions,
            [
                ("Retry", "launcher.prepared_build_retry"),
                ("Open log", "launcher.prepared_build_log")
            ]
        );
        assert_eq!(
            row.details,
            ["note: one", "note: two", "note: three", "note: four"],
            "the log's path stays behind Open log"
        );
        assert!(row.remove);
        assert_eq!(row.look, RowLook::Problem);
    }

    #[test]
    fn a_stale_build_says_why_and_offers_to_prepare_again() {
        let row = row(PreparedBuildState::Stale {
            reason: "it was made for editor 0.20".into(),
        });
        assert_eq!(
            row.headline,
            "The prepared Bevy build is out of date: it was made for editor 0.20."
        );
        assert_eq!(
            row.actions,
            [("Prepare again", "launcher.prepared_build_resume")]
        );
    }

    #[test]
    fn a_machine_that_could_not_make_one_says_why_and_offers_a_retry() {
        let row = row(PreparedBuildState::NotApplicable {
            reason: "no Rust toolchain.".into(),
        });
        assert_eq!(
            row.headline,
            "Bevy cannot be prepared for new projects: no Rust toolchain."
        );
        assert_eq!(row.actions, [("Retry", "launcher.prepared_build_retry")]);
    }

    #[test]
    fn an_unusable_build_says_so_plainly_and_offers_removal() {
        let row = row(PreparedBuildState::Unusable);
        assert_eq!(
            row.headline,
            "Bevy cannot be prepared for new projects: this cargo version lays out its build \
             folder differently, so the prepared build cannot be used."
        );
        assert!(row.actions.is_empty());
        assert!(row.remove);
    }

    #[test]
    fn a_removal_that_did_not_happen_is_said_under_the_line() {
        let row = prepared_row(
            &PreparedBuildState::Ready { size: 1_000 },
            &PreparedProgress::default(),
            RowExtras {
                notice: Some("The prepared Bevy build is in use and was not removed."),
                ..RowExtras::default()
            },
        )
        .unwrap();
        assert_eq!(
            row.details,
            ["The prepared Bevy build is in use and was not removed."]
        );
    }

    #[test]
    fn a_failed_check_holds_a_build_that_has_not_started_but_not_a_running_one() {
        let progress = PreparedProgress::default();
        let blocked = RowExtras {
            blocked: Some("Rust toolchain: rustc was not found"),
            ..RowExtras::default()
        };
        let held = prepared_row(&PreparedBuildState::Missing, &progress, blocked).unwrap();
        assert_eq!(
            held.headline,
            "Bevy cannot be prepared for new projects: Rust toolchain: rustc was not found."
        );
        let running = prepared_row(&PreparedBuildState::Building, &progress, blocked).unwrap();
        assert!(running.progress);
    }
}
