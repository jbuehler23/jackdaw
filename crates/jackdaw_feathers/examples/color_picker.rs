//! Interactive showcase for the editor color picker widget.
//!
//! Renders a colour swatch that opens the feathers colour picker, and prints
//! each edit the picker reports.

use bevy::feathers::FeathersPlugins;
use bevy::input_focus::InputDispatchPlugin;
use bevy::prelude::*;
use jackdaw_feathers::EditorFeathersPlugin;
use jackdaw_feathers::color_picker::{ColorPickerEdit, color_picker};

fn spawn(mut commands: Commands) {
    commands.spawn(Camera2d);

    let root = commands
        .spawn(Node {
            width: percent(100.0),
            height: percent(100.0),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        })
        .id();
    commands
        .spawn_scene(color_picker(Color::srgb(0.2, 0.6, 0.9)))
        .insert(ChildOf(root))
        .observe(|edit: On<ColorPickerEdit>| {
            info!("{:?} {:?}", edit.edit, edit.color);
        });
}

fn main() -> AppExit {
    App::new()
        .set_error_handler(bevy::ecs::error::error)
        .add_plugins((
            DefaultPlugins,
            FeathersPlugins.build().disable::<InputDispatchPlugin>(),
            EditorFeathersPlugin,
        ))
        .add_systems(Startup, spawn)
        .insert_resource(ClearColor(jackdaw_feathers::tokens::WINDOW_BG))
        .run()
}
