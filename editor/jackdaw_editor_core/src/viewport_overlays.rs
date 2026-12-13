use std::f32::consts::FRAC_PI_2;

use crate::brush::{self, BrushMeshCache};
use crate::entity_ops::EmptyEntity;
use crate::gizmos::gizmo_world_scale;
use crate::selection::Selected;
use crate::viewport::{AxisIndicator, MainViewportCamera, SceneViewport};
use crate::{JackdawDrawSystems, default_style};
use bevy::light::{FogVolume, VolumetricFog};
use bevy::picking::prelude::Pickable;
use bevy::prelude::*;
use bevy::ui::widget::ViewportNode;
use jackdaw_feathers::tokens;

#[derive(Component)]
struct AxisLabel;

/// Per-viewport storage for the X/Y/Z axis labels. One of these
/// components is attached to every `SceneViewport` entity so labels
/// stay scoped to the panel they belong to.
#[derive(Component)]
struct ViewportAxisLabels {
    labels: [Entity; 3],
}

/// Gizmo group for persistent entity markers (lights, cameras, empties)
/// and their selected-only spatial extents. Carries its own slight
/// negative `depth_bias` so the markers read on top of geometry,
/// separate from the transform gizmo's group.
#[derive(Default, Reflect, GizmoConfigGroup)]
struct EntityGizmoGroup;

pub struct ViewportOverlaysPlugin;

impl Plugin for ViewportOverlaysPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<OverlaySettings>()
            .init_gizmo_group::<EntityGizmoGroup>()
            .add_systems(Startup, configure_entity_gizmos)
            .add_systems(
                Update,
                ensure_axis_labels.run_if(in_state(crate::AppState::Editor)),
            )
            .add_systems(
                PostUpdate,
                draw_selection_bounding_boxes.in_set(JackdawDrawSystems),
            )
            .add_systems(
                Update,
                ensure_volumetric_fog.run_if(in_state(crate::AppState::Editor)),
            )
            .add_systems(
                PostUpdate,
                (
                    draw_point_light_gizmo,
                    draw_spot_light_gizmo,
                    draw_dir_light_gizmo,
                    draw_camera_gizmo,
                    draw_empty_entity_marker,
                    draw_animation_player_marker,
                    draw_audio_source_marker,
                    draw_fog_volume_gizmo,
                    draw_reflection_probe_gizmo,
                )
                    .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
                    .run_if(in_state(crate::AppState::Editor)),
            )
            .add_systems(
                PostUpdate,
                draw_coordinate_indicator.in_set(JackdawDrawSystems),
            )
            .add_systems(Update, (show_or_hide_grids, show_or_hide_icons));
    }
}

/// Show each viewport's ground grid while the grid overlay is on.
fn show_or_hide_grids(
    settings: Res<OverlaySettings>,
    viewports: Query<&crate::viewport::ViewportGrid>,
    mut grids: Query<&mut Visibility>,
) {
    let wanted = if settings.show_grid {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for grid in &viewports {
        if let Ok(mut visibility) = grids.get_mut(grid.0)
            && *visibility != wanted
        {
            *visibility = wanted;
        }
    }
}

/// Draw the entity markers while the icon overlay is on.
fn show_or_hide_icons(settings: Res<OverlaySettings>, mut store: ResMut<GizmoConfigStore>) {
    if !settings.is_changed() {
        return;
    }
    let (config, _) = store.config_mut::<EntityGizmoGroup>();
    if config.enabled != settings.show_icons {
        config.enabled = settings.show_icons;
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum BoundingBoxMode {
    /// Simple axis-aligned bounding box (12 edges).
    #[default]
    Aabb,
    /// Full convex hull wireframe showing all geometry edges.
    ConvexHull,
}

#[derive(Resource, Clone, PartialEq)]
pub struct OverlaySettings {
    pub show_bounding_boxes: bool,
    pub show_coordinate_indicator: bool,
    pub bounding_box_mode: BoundingBoxMode,
    pub show_face_grid: bool,
    /// Whether all visible brushes should show a wireframe outline.
    pub show_brush_wireframe: bool,
    /// Whether all visible brushes should show an outline. The
    /// current selection always shows an outline regardless of this
    /// setting.
    pub show_brush_outline: bool,
    pub show_alignment_guides: bool,
    /// The ground grid under each viewport.
    pub show_grid: bool,
    /// Markers drawn for lights, cameras and other entities with no mesh.
    pub show_icons: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            show_bounding_boxes: false,
            show_coordinate_indicator: true,
            bounding_box_mode: BoundingBoxMode::default(),
            show_face_grid: false,
            show_brush_wireframe: false,
            show_brush_outline: true,
            show_alignment_guides: true,
            show_grid: true,
            show_icons: true,
        }
    }
}

/// Draw bounding boxes around selected entities with geometry.
fn draw_selection_bounding_boxes(
    mut gizmos: Gizmos,
    settings: Res<OverlaySettings>,
    selected: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&BrushMeshCache>,
            &InheritedVisibility,
        ),
        With<Selected>,
    >,
    children_query: Query<&Children>,
    mesh_query: Query<(&Mesh3d, &GlobalTransform)>,
    meshes: Res<Assets<Mesh>>,
    view_dependent: Query<(), With<crate::ViewDependentBounds>>,
    authored_bounds: Query<&bevy::camera::primitives::Aabb>,
) {
    let color = default_style::SELECTION_BBOX;

    for (entity, global_tf, maybe_brush_cache, inherited_vis) in &selected {
        if !inherited_vis.get() {
            continue;
        }
        // Brushes get their selection highlight via chunk-material
        // swap (`ensure_brush_chunk_materials`), so their AABB is
        // gated behind the explicit "show bounding boxes" overlay
        // setting to avoid double visual feedback. Non-brush mesh
        // entities (Cube/Sphere prefabs, user gltf imports, etc.)
        // have no other selection cue and ALWAYS draw the AABB.
        let is_brush = maybe_brush_cache.is_some();
        if is_brush && !settings.show_bounding_boxes {
            continue;
        }
        // Collect world-space vertices
        let world_verts = if let Some(cache) = maybe_brush_cache {
            if cache.vertices.is_empty() {
                continue;
            }
            match settings.bounding_box_mode {
                BoundingBoxMode::ConvexHull => {
                    // Convex hull mode for brushes: use face polygons directly
                    let verts: Vec<Vec3> = cache
                        .vertices
                        .iter()
                        .map(|v| global_tf.transform_point(*v))
                        .collect();
                    draw_hull_wireframe(&mut gizmos, &verts, &cache.face_polygons, color);
                    continue;
                }
                BoundingBoxMode::Aabb => cache
                    .vertices
                    .iter()
                    .map(|v| global_tf.transform_point(*v))
                    .collect::<Vec<Vec3>>(),
            }
        } else {
            let mut verts = Vec::new();
            collect_measurable_world_vertices(
                entity,
                &children_query,
                &mesh_query,
                &view_dependent,
                &authored_bounds,
                global_tf,
                &meshes,
                &mut verts,
            );
            if verts.is_empty() {
                continue;
            }
            verts
        };

        match settings.bounding_box_mode {
            BoundingBoxMode::Aabb => {
                let (min, max) = aabb_from_points(&world_verts);
                draw_aabb_wireframe(&mut gizmos, min, max, color);
            }
            BoundingBoxMode::ConvexHull => {
                let Ok((hull_positions, hull_tris)) = jackdaw_hull::convex_hull(&world_verts)
                else {
                    continue;
                };
                if hull_positions.is_empty() || hull_tris.is_empty() {
                    continue;
                }

                let hull_faces = brush::merge_hull_triangles(&hull_positions, &hull_tris);
                let face_polygons: Vec<Vec<usize>> =
                    hull_faces.into_iter().map(|f| f.vertex_indices).collect();
                draw_hull_wireframe(&mut gizmos, &hull_positions, &face_polygons, color);
            }
        }
    }
}

/// An `Aabb`'s eight corners in world space, so a caller that measures geometry
/// by its vertices can take a stated extent the same way.
pub(crate) fn aabb_corners(
    aabb: &bevy::camera::primitives::Aabb,
    global_tf: &GlobalTransform,
) -> Vec<Vec3> {
    let center = Vec3::from(aabb.center);
    let half = Vec3::from(aabb.half_extents);
    let mut corners = Vec::with_capacity(8);
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            for sz in [-1.0, 1.0] {
                let local = center + half * Vec3::new(sx, sy, sz);
                corners.push(global_tf.transform_point(local));
            }
        }
    }
    corners
}

/// Compute axis-aligned bounding box from a set of points.
pub(crate) fn aabb_from_points(points: &[Vec3]) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    for &p in points {
        min = min.min(p);
        max = max.max(p);
    }
    (min, max)
}

/// Draw 12 edges of an axis-aligned bounding box.
fn draw_aabb_wireframe(gizmos: &mut Gizmos, min: Vec3, max: Vec3, color: Color) {
    let corners = [
        Vec3::new(min.x, min.y, min.z),
        Vec3::new(max.x, min.y, min.z),
        Vec3::new(max.x, max.y, min.z),
        Vec3::new(min.x, max.y, min.z),
        Vec3::new(min.x, min.y, max.z),
        Vec3::new(max.x, min.y, max.z),
        Vec3::new(max.x, max.y, max.z),
        Vec3::new(min.x, max.y, max.z),
    ];
    // Bottom face
    gizmos.line(corners[0], corners[1], color);
    gizmos.line(corners[1], corners[2], color);
    gizmos.line(corners[2], corners[3], color);
    gizmos.line(corners[3], corners[0], color);
    // Top face
    gizmos.line(corners[4], corners[5], color);
    gizmos.line(corners[5], corners[6], color);
    gizmos.line(corners[6], corners[7], color);
    gizmos.line(corners[7], corners[4], color);
    // Vertical edges
    gizmos.line(corners[0], corners[4], color);
    gizmos.line(corners[1], corners[5], color);
    gizmos.line(corners[2], corners[6], color);
    gizmos.line(corners[3], corners[7], color);
}

/// Draw unique edges from face polygons as wireframe lines.
fn draw_hull_wireframe(
    gizmos: &mut Gizmos,
    world_verts: &[Vec3],
    face_polygons: &[Vec<usize>],
    color: Color,
) {
    let mut drawn: Vec<(usize, usize)> = Vec::new();
    for polygon in face_polygons {
        if polygon.len() < 2 {
            continue;
        }
        for i in 0..polygon.len() {
            let a = polygon[i];
            let b = polygon[(i + 1) % polygon.len()];
            let edge = (a.min(b), a.max(b));
            if !drawn.contains(&edge) {
                drawn.push(edge);
                gizmos.line(world_verts[edge.0], world_verts[edge.1], color);
            }
        }
    }
}

/// Recursively collect world-space vertex positions from Mesh3d components,
/// skipping [`crate::ViewDependentBounds`] subtrees whole.
///
/// Geometry rebuilt around the viewer does not describe its own extent: a
/// terrain's clipmap rings emit their vertex lattice centred on the viewer, so
/// a box measured from them walks away with it. Such an entity carries its own
/// `Aabb` for the extent it occupies, which a caller reads instead.
///
/// Returns whether a *descendant* subtree was pruned, which is not the same as
/// no vertices coming back: a terrain with a prop parented onto it yields the
/// prop's vertices and nothing of the ground, so a caller that reached for the
/// authored extent only on an empty result would box the prop alone. See
/// [`collect_measurable_world_vertices`] for that pairing.
///
/// `entity` itself carrying the marker is *not* reported as a prune: the whole
/// call describes viewer-following geometry and has no extent to contribute.
pub(crate) fn collect_descendant_mesh_world_vertices(
    entity: Entity,
    children_query: &Query<&Children>,
    mesh_query: &Query<(&Mesh3d, &GlobalTransform)>,
    view_dependent: &Query<(), With<crate::ViewDependentBounds>>,
    meshes: &Assets<Mesh>,
    out: &mut Vec<Vec3>,
) -> DescendantGeometry {
    if view_dependent.contains(entity) {
        return DescendantGeometry::SelfViewDependent;
    }
    let mut pruned = false;
    if let Ok((mesh3d, global_tf)) = mesh_query.get(entity)
        && let Some(mesh) = meshes.get(&mesh3d.0)
        && let Some(positions) = mesh
            .try_attribute(Mesh::ATTRIBUTE_POSITION)
            .ok()
            .and_then(|attr| attr.as_float3())
    {
        for pos in positions {
            out.push(global_tf.transform_point(Vec3::from_array(*pos)));
        }
    }
    if let Ok(children) = children_query.get(entity) {
        for child in children.iter() {
            pruned |= collect_descendant_mesh_world_vertices(
                child,
                children_query,
                mesh_query,
                view_dependent,
                meshes,
                out,
            )
            .pruned_something();
        }
    }
    if pruned {
        DescendantGeometry::PrunedDescendant
    } else {
        DescendantGeometry::Measured
    }
}

/// What a walk of an entity's descendant geometry found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DescendantGeometry {
    /// Every mesh under `entity` was measurable and is in `out`.
    Measured,
    /// At least one descendant subtree was skipped for following the viewer.
    /// `entity`'s own authored extent supplies the missing part.
    PrunedDescendant,
    /// `entity` *is* viewer-following geometry, with no extent of its own to
    /// offer: a clipmap ring's `Aabb` is re-derived from a viewer-centred
    /// lattice on every remesh, so reading it hands back a box that moves with
    /// the camera.
    SelfViewDependent,
}

impl DescendantGeometry {
    /// Whether a subtree was skipped, at any depth including this node.
    fn pruned_something(self) -> bool {
        !matches!(self, Self::Measured)
    }
}

/// Every world-space vertex describing the extent of `entity`: its measurable
/// descendant geometry, plus its own authored `Aabb` whenever a *descendant*
/// [`crate::ViewDependentBounds`] subtree was skipped.
///
/// The two are unioned. A terrain root contributes its authored extent in place
/// of the clipmap rings under it; a terrain with a prop parented onto it
/// contributes both, so the box holds the ground and the prop rather than
/// collapsing onto whichever had vertices.
///
/// An entity that is *itself* marked contributes nothing. Callers like
/// `alignment_guides::cache_reference_coords` walk every entity in the scene one
/// at a time, so each clipmap ring arrives here on its own, and a ring's `Aabb`
/// is the viewer-centred lattice it was last rebuilt as; unioning that would put
/// camera-following coordinates into the snap targets.
pub(crate) fn collect_measurable_world_vertices(
    entity: Entity,
    children_query: &Query<&Children>,
    mesh_query: &Query<(&Mesh3d, &GlobalTransform)>,
    view_dependent: &Query<(), With<crate::ViewDependentBounds>>,
    authored_bounds: &Query<&bevy::camera::primitives::Aabb>,
    global_tf: &GlobalTransform,
    meshes: &Assets<Mesh>,
    out: &mut Vec<Vec3>,
) {
    let found = collect_descendant_mesh_world_vertices(
        entity,
        children_query,
        mesh_query,
        view_dependent,
        meshes,
        out,
    );
    if found == DescendantGeometry::PrunedDescendant
        && let Ok(aabb) = authored_bounds.get(entity)
    {
        out.extend(aabb_corners(aabb, global_tf));
    }
}

fn configure_entity_gizmos(mut config_store: ResMut<GizmoConfigStore>) {
    let (config, _) = config_store.config_mut::<EntityGizmoGroup>();
    config.depth_bias = -1.0;
}

/// Camera-distance scale for a constant on-screen marker size at
/// `marker_pos`, or a small fixed world size when no main-viewport
/// camera is available.
fn marker_scale(
    camera_query: &Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    marker_pos: Vec3,
) -> f32 {
    const FALLBACK_SCALE: f32 = 1.0;
    match camera_query.iter().next() {
        Some((cam_tf, projection)) => gizmo_world_scale(projection, cam_tf, marker_pos),
        None => FALLBACK_SCALE,
    }
}

/// Bright bounding-box color when selected, dim marker color otherwise.
fn marker_color(is_selected: bool) -> Color {
    if is_selected {
        default_style::SELECTION_BBOX
    } else {
        default_style::ENTITY_MARKER_UNSELECTED
    }
}

/// Filter matching scene-authored entities loaded from a `.bsn` document
/// ([`jackdaw_bsn::AstNodeRef`]) as well as freshly spawned templates carrying
/// `Marker` before document registration, while excluding editor-internal
/// entities ([`crate::EditorEntity`]).
type SceneAuthoredFilter<Marker> = (
    Or<(With<jackdaw_bsn::AstNodeRef>, With<Marker>)>,
    Without<crate::EditorEntity>,
);

/// Point light: three axis-aligned circles at range radius. Filtered
/// to scene-authored lights so editor-local lights (e.g. the
/// material-preview rig) stay out of the main viewport.
fn draw_point_light_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (
            Entity,
            &PointLight,
            &GlobalTransform,
            &InheritedVisibility,
            Has<Selected>,
        ),
        SceneAuthoredFilter<crate::entity_ops::SceneLight>,
    >,
) {
    for (_entity, light, tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = tf.translation();
        // Always-on constant-size marker so the light is findable.
        let scale = marker_scale(&camera_query, pos);
        gizmos.sphere(Isometry3d::from_translation(pos), scale * 0.15, color);

        // Full range extent only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        gizmos.circle(
            Isometry3d::new(pos, Quat::from_rotation_x(FRAC_PI_2)),
            light.range,
            color,
        );
        gizmos.circle(Isometry3d::new(pos, Quat::IDENTITY), light.range, color);
        gizmos.circle(
            Isometry3d::new(pos, Quat::from_rotation_y(FRAC_PI_2)),
            light.range,
            color,
        );
    }
}

/// Spot light cone: `outer_angle` and `range`.
fn draw_spot_light_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (
            &SpotLight,
            &GlobalTransform,
            &InheritedVisibility,
            Has<Selected>,
        ),
        SceneAuthoredFilter<crate::entity_ops::SceneLight>,
    >,
) {
    for (light, tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = tf.translation();
        // Always-on constant-size marker so the light is findable.
        let scale = marker_scale(&camera_query, pos);
        gizmos.sphere(Isometry3d::from_translation(pos), scale * 0.15, color);

        // Full cone extent only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        let fwd = tf.forward().as_vec3();
        let right = tf.right().as_vec3();
        let up = tf.up().as_vec3();
        let r = light.range * light.outer_angle.tan();
        let tip = pos + fwd * light.range;
        // Circle at cone end
        gizmos.circle(
            Isometry3d::new(tip, tf.compute_transform().rotation),
            r,
            color,
        );
        // 4 lines from origin to circle edges
        gizmos.line(pos, tip + right * r, color);
        gizmos.line(pos, tip - right * r, color);
        gizmos.line(pos, tip + up * r, color);
        gizmos.line(pos, tip - up * r, color);
    }
}

/// Directional light: arrow along the forward direction.
fn draw_dir_light_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (&GlobalTransform, &InheritedVisibility, Has<Selected>),
        (
            With<DirectionalLight>,
            SceneAuthoredFilter<crate::entity_ops::SceneLight>,
        ),
    >,
) {
    for (tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = tf.translation();
        let dir = tf.forward().as_vec3();
        // Always-on constant-size marker: a small sphere plus a short
        // forward arrow so the light's direction reads.
        let scale = marker_scale(&camera_query, pos);
        gizmos.sphere(Isometry3d::from_translation(pos), scale * 0.15, color);
        gizmos.arrow(pos, pos + dir * (scale * 0.6), color);

        // Full direction arrow only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        gizmos.arrow(pos, pos + dir * 2.0, color);
    }
}

type CameraGizmoFilter = (
    Or<(
        With<Camera3d>,
        With<Camera2d>,
        With<crate::entity_ops::SceneCamera>,
    )>,
    SceneAuthoredFilter<crate::entity_ops::SceneCamera>,
);

/// Camera frustum. Filtered to scene-authored cameras (`.bsn` document
/// nodes or [`SceneCamera`](crate::entity_ops::SceneCamera)) so the main
/// viewport camera and preview cameras don't get a frustum gizmo.
fn draw_camera_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (
            &Projection,
            &GlobalTransform,
            &InheritedVisibility,
            Has<Selected>,
        ),
        CameraGizmoFilter,
    >,
) {
    for (projection, tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = tf.translation();
        // Always-on constant-size marker: a small body cube oriented
        // with the camera so it is findable.
        let scale = marker_scale(&camera_query, pos);
        let body = Transform {
            translation: pos,
            rotation: tf.rotation(),
            scale: Vec3::splat(scale * 0.18 * 2.0),
        };
        gizmos.cube(body, color);

        // Full frustum only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        let Projection::Perspective(proj) = projection else {
            continue;
        };
        let depth = 2.0;
        let half_v = depth * (proj.fov / 2.0).tan();
        let half_h = half_v * proj.aspect_ratio;
        let fwd = tf.forward().as_vec3();
        let right = tf.right().as_vec3();
        let up = tf.up().as_vec3();
        let far_center = pos + fwd * depth;
        let corners = [
            far_center + right * half_h + up * half_v,
            far_center - right * half_h + up * half_v,
            far_center - right * half_h - up * half_v,
            far_center + right * half_h - up * half_v,
        ];
        // 4 lines from origin to far corners
        for &c in &corners {
            gizmos.line(pos, c, color);
        }
        // Far rectangle
        for i in 0..4 {
            gizmos.line(corners[i], corners[(i + 1) % 4], color);
        }
    }
}

/// Gizmo marker for entities tagged with
/// [`crate::entity_ops::EmptyEntity`]: small wireframe cube at the
/// origin so the entity is findable and selectable. Skipped once the
/// entity has any descendant `Mesh3d`.
fn draw_empty_entity_marker(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    query: Query<
        (
            Entity,
            &GlobalTransform,
            &InheritedVisibility,
            Has<Selected>,
        ),
        With<EmptyEntity>,
    >,
    children_query: Query<&Children>,
    mesh_query: Query<(), With<Mesh3d>>,
) {
    // Fixed 0.5-unit cube so the marker is visible at any camera
    // distance. Not the world AABB: nothing to compute one from.
    const SIZE: f32 = 0.5;
    for (entity, tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        if mesh_query.contains(entity)
            || children_query
                .iter_descendants(entity)
                .any(|child| mesh_query.contains(child))
        {
            continue;
        }
        let color = marker_color(selected);
        let pos = tf.translation();
        gizmos.cube(
            Transform::from_translation(pos).with_scale(Vec3::splat(SIZE)),
            color,
        );
    }
}

/// Always-on constant-size marker for entities tagged with
/// [`SceneAnimationPlayer`](crate::entity_ops::SceneAnimationPlayer):
/// a small wireframe octahedron. These entities have no spatial
/// extent, so the marker is the only on-screen cue.
fn draw_animation_player_marker(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (&GlobalTransform, &InheritedVisibility, Has<Selected>),
        With<crate::entity_ops::SceneAnimationPlayer>,
    >,
) {
    for (tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let pos = tf.translation();
        let color = marker_color(selected);
        let scale = marker_scale(&camera_query, pos);
        let r = scale * 0.18;
        let px = pos + Vec3::X * r;
        let nx = pos - Vec3::X * r;
        let py = pos + Vec3::Y * r;
        let ny = pos - Vec3::Y * r;
        let pz = pos + Vec3::Z * r;
        let nz = pos - Vec3::Z * r;
        // Top apex (py) and bottom apex (ny) each connect to the four
        // equatorial points, forming the eight edges of the
        // octahedron's two pyramids, plus the four equatorial edges.
        for &equator in &[px, pz, nx, nz] {
            gizmos.line(py, equator, color);
            gizmos.line(ny, equator, color);
        }
        gizmos.line(px, pz, color);
        gizmos.line(pz, nx, color);
        gizmos.line(nx, nz, color);
        gizmos.line(nz, px, color);
    }
}

/// Always-on constant-size marker for entities tagged with
/// [`SceneAudioSource`](crate::entity_ops::SceneAudioSource): a small
/// wireframe cube. These entities have no spatial extent, so the
/// marker is the only on-screen cue.
fn draw_audio_source_marker(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (&GlobalTransform, &InheritedVisibility, Has<Selected>),
        With<crate::entity_ops::SceneAudioSource>,
    >,
) {
    for (tf, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let pos = tf.translation();
        let color = marker_color(selected);
        let scale = marker_scale(&camera_query, pos);
        gizmos.cube(
            Transform::from_translation(pos).with_scale(Vec3::splat(scale * 0.18)),
            color,
        );
    }
}

/// `FogVolume` only renders through a camera that also carries
/// `VolumetricFog`. When any scene fog volume exists, give each main
/// viewport camera the volumetric-fog pass so the fog is visible.
fn ensure_volumetric_fog(
    mut commands: Commands,
    fog_volumes: Query<
        (),
        (
            With<FogVolume>,
            SceneAuthoredFilter<crate::entity_ops::SceneFogVolume>,
        ),
    >,
    cameras: Query<Entity, (With<MainViewportCamera>, Without<VolumetricFog>)>,
) {
    if fog_volumes.is_empty() {
        return;
    }
    for camera in &cameras {
        commands
            .entity(camera)
            .insert_if_new(VolumetricFog::default());
    }
}

/// Fog volume: small constant-size marker so it stays findable, plus
/// the actual volume box (unit cube scaled by `Transform.scale`) when
/// selected or the bounding-box override is on. Filtered to
/// scene-authored fog volumes.
fn draw_fog_volume_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (&GlobalTransform, &InheritedVisibility, Has<Selected>),
        (
            With<FogVolume>,
            SceneAuthoredFilter<crate::entity_ops::SceneFogVolume>,
        ),
    >,
) {
    for (global, inherited_vis, selected) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = global.translation();
        let scale = marker_scale(&camera_query, pos);
        gizmos.cube(
            Transform::from_translation(pos).with_scale(Vec3::splat(scale * 0.18)),
            color,
        );

        // Actual volume extent only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        gizmos.cube(global.compute_transform(), color);
    }
}

/// Reflection probe: small constant-size marker so it stays findable,
/// plus the influence-region box (unit cube scaled by `Transform.scale`)
/// and the inner box its blend distance leaves at full strength, when
/// selected or the bounding-box override is on. Filtered by the
/// [`SceneReflectionProbe`](crate::entity_ops::SceneReflectionProbe)
/// marker.
fn draw_reflection_probe_gizmo(
    mut gizmos: Gizmos<EntityGizmoGroup>,
    settings: Res<OverlaySettings>,
    camera_query: Query<(&GlobalTransform, &Projection), With<MainViewportCamera>>,
    query: Query<
        (
            &GlobalTransform,
            &InheritedVisibility,
            Has<Selected>,
            Option<&jackdaw_scene_types::ReflectionProbe>,
        ),
        Or<(
            With<crate::entity_ops::SceneReflectionProbe>,
            With<jackdaw_scene_types::ReflectionProbe>,
        )>,
    >,
) {
    for (global, inherited_vis, selected, probe) in &query {
        if !inherited_vis.get() {
            continue;
        }
        let color = marker_color(selected);
        let pos = global.translation();
        let scale = marker_scale(&camera_query, pos);
        gizmos.cube(
            Transform::from_translation(pos).with_scale(Vec3::splat(scale * 0.18)),
            color,
        );

        // Influence region only when selected or the override is on.
        if !(selected || settings.show_bounding_boxes) {
            continue;
        }
        let placed = global.compute_transform();
        gizmos.cube(placed, color);
        if let Some(probe) = probe {
            let inner = (placed.scale.abs() - Vec3::splat(probe.blend_distance.max(0.0) * 2.0))
                .max(Vec3::ZERO);
            gizmos.cube(placed.with_scale(inner), color.with_alpha(0.35));
        }
    }
}

/// Each `SceneViewport` gets its own X/Y/Z axis label trio parented
/// to the viewport's UI node. Runs each frame so freshly-spawned
/// viewport panels (quad-view, drag-drop, workspace switch) pick up
/// labels without a startup-only initialiser.
fn ensure_axis_labels(
    mut commands: Commands,
    viewports: Query<Entity, (With<SceneViewport>, Without<ViewportAxisLabels>)>,
) {
    for viewport_entity in &viewports {
        let labels = [
            ("X", default_style::AXIS_X_BRIGHT),
            ("Y", default_style::AXIS_Y_BRIGHT),
            ("Z", default_style::AXIS_Z_BRIGHT),
        ];
        let mut entities = [Entity::PLACEHOLDER; 3];
        for (i, (letter, color)) in labels.iter().enumerate() {
            entities[i] = commands
                .spawn((
                    AxisLabel,
                    crate::EditorEntity,
                    crate::NonSerializable,
                    Text::new(*letter),
                    TextFont {
                        font_size: tokens::TEXT_SIZE,
                        ..default()
                    },
                    TextColor(*color),
                    Node {
                        position_type: PositionType::Absolute,
                        ..default()
                    },
                    // Any hovered node other than the viewport's own suppresses
                    // viewport gestures, and these labels sit over one corner of it.
                    Pickable::IGNORE,
                    ChildOf(viewport_entity),
                ))
                .id();
        }
        commands
            .entity(viewport_entity)
            .insert(ViewportAxisLabels { labels: entities });
    }
}

/// Where a viewport's axis indicator sits, in normalized device coordinates:
/// the top right corner, inset from both edges.
const AXIS_INDICATOR_NDC: Vec2 = Vec2::new(0.85, 0.80);

/// Position each viewport's axis indicator in front of its own camera
/// and update the matching label positions.
///
/// The indicator itself is a retained [`bevy::gizmos::retained::Gizmo`]
/// entity carrying the viewport's private `RenderLayers`, spawned in
/// `viewport::build_viewport_panel`. Per-camera `RenderLayers` gating
/// is what keeps each indicator scoped to one viewport: an immediate
/// `Gizmos` line at a world-space position would otherwise leak into
/// every camera that has the same point in its frustum, which is what
/// produced ghost indicators in adjacent panels with overlapping
/// world-space positions.
///
/// We write both `Transform` and `GlobalTransform` so the render
/// extraction (which reads `GlobalTransform`) sees the updated pose
/// the same frame, regardless of where the system slots relative to
/// `TransformSystems::Propagate`.
fn draw_coordinate_indicator(
    settings: Res<OverlaySettings>,
    cameras: Query<
        (&Camera, &GlobalTransform, &Projection),
        (
            With<crate::viewport::MainViewportCamera>,
            Without<AxisIndicator>,
        ),
    >,
    viewports: Query<(&ComputedNode, &ViewportNode, &ViewportAxisLabels), With<SceneViewport>>,
    mut label_query: Query<(&mut Node, &mut Visibility), With<AxisLabel>>,
    mut indicators: Query<
        (
            &AxisIndicator,
            &mut Transform,
            &mut GlobalTransform,
            &mut Visibility,
        ),
        (
            Without<AxisLabel>,
            Without<crate::viewport::MainViewportCamera>,
        ),
    >,
) {
    if !settings.show_coordinate_indicator {
        for (_, mut vis) in &mut label_query {
            *vis = Visibility::Hidden;
        }
        for (_, _, _, mut vis) in &mut indicators {
            *vis = Visibility::Hidden;
        }
        return;
    }

    // Place each indicator entity in front of its camera and resize
    // it for the camera's fov so it occupies a stable on-screen
    // fraction; labels follow at the projected tip positions.
    for (computed, viewport_node, axis_labels) in &viewports {
        let Some(camera_entity) = viewport_node.camera else {
            continue;
        };
        let Ok((camera, cam_tf, projection)) = cameras.get(camera_entity) else {
            continue;
        };
        let Projection::Perspective(proj) = projection else {
            continue;
        };

        let depth = 0.5;
        let half_height = depth * (proj.fov / 2.0).tan();
        let half_width = half_height * proj.aspect_ratio;
        let indicator_pos = cam_tf.translation()
            + cam_tf.forward().as_vec3() * depth
            + cam_tf.right().as_vec3() * (AXIS_INDICATOR_NDC.x * half_width)
            + cam_tf.up().as_vec3() * (AXIS_INDICATOR_NDC.y * half_height);
        let size = half_height * 0.07;
        let pose = Transform {
            translation: indicator_pos,
            rotation: Quat::IDENTITY,
            scale: Vec3::splat(size),
        };

        for (link, mut tf, mut gtf, mut vis) in &mut indicators {
            if link.camera != camera_entity {
                continue;
            }
            *tf = pose;
            *gtf = GlobalTransform::from(pose);
            *vis = Visibility::Inherited;
        }

        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        let vp_node_size = computed.size();
        let render_target_size = camera.logical_viewport_size().unwrap_or(vp_node_size);

        for (i, label_entity) in axis_labels.labels.iter().enumerate() {
            if let Ok((mut node, mut vis)) = label_query.get_mut(*label_entity) {
                let tip_pos = indicator_pos + axes[i] * size * 1.35;
                if let Ok(vp_coords) = camera.world_to_viewport(cam_tf, tip_pos) {
                    let ui_pos = vp_coords * vp_node_size / render_target_size;
                    let left = Val::Px(ui_pos.x - 4.0);
                    let top = Val::Px(ui_pos.y - 7.0);
                    if node.left != left || node.top != top {
                        node.left = left;
                        node.top = top;
                    }
                    vis.set_if_neq(Visibility::Inherited);
                } else {
                    *vis = Visibility::Hidden;
                }
            }
        }
    }
}

/// A selection box is measured from descendant mesh vertices, and a terrain's
/// descendants are clipmap rings whose vertex lattice is emitted centred on the
/// viewer. The rings carry [`crate::ViewDependentBounds`] and the walk skips
/// them, so the box does not grow as the camera walks away.
#[cfg(test)]
mod selection_bounds_tests {
    use bevy::asset::RenderAssetUsages;
    use bevy::camera::primitives::Aabb;
    use bevy::mesh::PrimitiveTopology;

    use super::*;

    /// A single triangle at the given world offset, as a mesh entity.
    fn quad(world: &mut World, offset: Vec3, view_dependent: bool) -> Entity {
        let mesh = world.resource_mut::<Assets<Mesh>>().add(
            Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_POSITION,
                vec![[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [1.0, 0.0, 1.0]],
            ),
        );
        let mut entity = world.spawn((
            Mesh3d(mesh),
            Transform::from_translation(offset),
            GlobalTransform::from_translation(offset),
        ));
        if view_dependent {
            entity.insert(crate::ViewDependentBounds);
        }
        entity.id()
    }

    fn collect(world: &mut World, root: Entity) -> Vec<Vec3> {
        world
            .run_system_cached_with(
                |root: In<Entity>,
                 children_query: Query<&Children>,
                 mesh_query: Query<(&Mesh3d, &GlobalTransform)>,
                 view_dependent: Query<(), With<crate::ViewDependentBounds>>,
                 meshes: Res<Assets<Mesh>>| {
                    let mut out = Vec::new();
                    collect_descendant_mesh_world_vertices(
                        *root,
                        &children_query,
                        &mesh_query,
                        &view_dependent,
                        &meshes,
                        &mut out,
                    );
                    out
                },
                root,
            )
            .expect("system runs")
    }

    fn measurable(world: &mut World, root: Entity) -> Vec<Vec3> {
        world
            .run_system_cached_with(
                |root: In<Entity>,
                 children_query: Query<&Children>,
                 mesh_query: Query<(&Mesh3d, &GlobalTransform)>,
                 view_dependent: Query<(), With<crate::ViewDependentBounds>>,
                 authored_bounds: Query<&Aabb>,
                 transforms: Query<&GlobalTransform>,
                 meshes: Res<Assets<Mesh>>| {
                    let global_tf = transforms.get(*root).copied().unwrap_or_default();
                    let mut out = Vec::new();
                    collect_measurable_world_vertices(
                        *root,
                        &children_query,
                        &mesh_query,
                        &view_dependent,
                        &authored_bounds,
                        &global_tf,
                        &meshes,
                        &mut out,
                    );
                    out
                },
                root,
            )
            .expect("system runs")
    }

    fn world() -> World {
        let mut world = World::new();
        world.insert_resource(Assets::<Mesh>::default());
        world
    }

    #[test]
    fn a_view_dependent_child_contributes_no_vertices_however_far_it_reaches() {
        let mut world = world();
        let root = world
            .spawn((Transform::default(), GlobalTransform::default()))
            .id();
        let ring = quad(&mut world, Vec3::new(500.0, 0.0, 500.0), true);
        world.entity_mut(root).add_child(ring);

        assert!(
            collect(&mut world, root).is_empty(),
            "geometry rebuilt around the viewer cannot say how large the entity is"
        );
    }

    /// The pruning covers the subtree, not just the node: a ring's children are laid out
    /// around the viewer with it.
    #[test]
    fn pruning_a_view_dependent_node_prunes_what_hangs_below_it() {
        let mut world = world();
        let root = world
            .spawn((Transform::default(), GlobalTransform::default()))
            .id();
        let ring = world
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                crate::ViewDependentBounds,
            ))
            .id();
        let inner = quad(&mut world, Vec3::new(900.0, 0.0, 0.0), false);
        world.entity_mut(ring).add_child(inner);
        world.entity_mut(root).add_child(ring);

        assert!(collect(&mut world, root).is_empty());
    }

    #[test]
    fn ordinary_descendant_geometry_is_still_measured() {
        let mut world = world();
        let root = world
            .spawn((Transform::default(), GlobalTransform::default()))
            .id();
        let child = quad(&mut world, Vec3::new(5.0, 0.0, 0.0), false);
        world.entity_mut(root).add_child(child);

        let verts = collect(&mut world, root);
        assert_eq!(verts.len(), 3);
        let (min, max) = aabb_from_points(&verts);
        assert_eq!(min.x, 4.0);
        assert_eq!(max.x, 6.0);
    }

    /// A terrain's box falls back to the authored extent it carries, which does not move
    /// with the camera.
    #[test]
    fn an_authored_aabb_measures_the_extent_it_states() {
        let aabb = Aabb::from_min_max(Vec3::new(-50.0, 0.0, -50.0), Vec3::new(50.0, 8.0, 50.0));
        let corners = aabb_corners(&aabb, &GlobalTransform::from_translation(Vec3::X * 10.0));

        assert_eq!(corners.len(), 8);
        let (min, max) = aabb_from_points(&corners);
        assert_eq!(min, Vec3::new(-40.0, 0.0, -50.0));
        assert_eq!(max, Vec3::new(60.0, 8.0, 50.0));
    }

    /// The fallback is a union rather than a substitution: a prop parented onto a terrain
    /// gives the walk something to return, so a fallback gated on an empty result would
    /// collapse the box onto the prop and drop the ground.
    #[test]
    fn a_prop_parented_onto_view_dependent_ground_does_not_shrink_the_box_to_itself() {
        let mut world = world();
        let root = world
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Aabb::from_min_max(Vec3::new(-512.0, 0.0, -512.0), Vec3::new(512.0, 4.0, 512.0)),
            ))
            .id();
        let ring = quad(&mut world, Vec3::new(900.0, 0.0, 900.0), true);
        let prop = quad(&mut world, Vec3::new(3.0, 0.0, 3.0), false);
        world.entity_mut(root).add_child(ring);
        world.entity_mut(root).add_child(prop);

        let verts = measurable(&mut world, root);
        let (min, max) = aabb_from_points(&verts);

        assert_eq!(
            (min.x, max.x),
            (-512.0, 512.0),
            "the authored ground is in the box, not just the prop"
        );
        assert!(
            max.z <= 512.0 && min.z >= -512.0,
            "and the ring that followed the camera to 900 is not: {min:?}..{max:?}"
        );
    }

    /// An entity whose prop sticks out past its authored extent keeps the prop in the box.
    #[test]
    fn a_prop_reaching_past_the_authored_extent_still_widens_the_box() {
        let mut world = world();
        let root = world
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Aabb::from_min_max(Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 2.0, 10.0)),
            ))
            .id();
        let ring = quad(&mut world, Vec3::new(900.0, 0.0, 0.0), true);
        let prop = quad(&mut world, Vec3::new(30.0, 0.0, 0.0), false);
        world.entity_mut(root).add_child(ring);
        world.entity_mut(root).add_child(prop);

        let (min, max) = aabb_from_points(&measurable(&mut world, root));
        assert_eq!(min.x, -10.0, "the authored extent sets the near edge");
        assert_eq!(max.x, 31.0, "the prop sets the far one");
    }

    /// A clipmap ring carries the marker (`TerrainSurface` requires it) *and* an `Aabb` that
    /// bevy re-derives from the viewer-centred lattice on every remesh.
    /// `cache_reference_coords` walks every non-selected entity one at a time, so a ring
    /// arrives as the queried entity itself and must contribute nothing, or a dragged object
    /// snaps to different coordinates depending on where the camera stands.
    #[test]
    fn a_marked_entity_queried_directly_contributes_nothing() {
        let mut world = world();
        let ring = quad(&mut world, Vec3::new(500.0, 0.0, 500.0), true);
        world
            .entity_mut(ring)
            .insert(Aabb::from_min_max(Vec3::splat(-320.0), Vec3::splat(320.0)));

        assert!(
            measurable(&mut world, ring).is_empty(),
            "a ring's own Aabb is the camera-centred lattice; unioning it would \
             re-admit viewer-following coordinates"
        );
    }

    /// A ring moved by the camera still contributes nothing, so two camera positions give
    /// identical snap targets.
    #[test]
    fn a_marked_entity_contributes_nothing_from_any_camera_position() {
        let mut world = world();
        let near = quad(&mut world, Vec3::ZERO, true);
        world
            .entity_mut(near)
            .insert(Aabb::from_min_max(Vec3::splat(-32.0), Vec3::splat(32.0)));
        let far = quad(&mut world, Vec3::splat(900.0), true);
        world
            .entity_mut(far)
            .insert(Aabb::from_min_max(Vec3::splat(-320.0), Vec3::splat(320.0)));

        assert_eq!(measurable(&mut world, near), measurable(&mut world, far));
    }

    /// A terrain root is *unmarked* (`spawn_terrain_entity` adds no `ViewDependentBounds`)
    /// and unions its authored extent in place of the marked rings beneath it.
    #[test]
    fn an_unmarked_root_with_marked_descendants_unions_its_authored_extent() {
        let mut world = world();
        let root = world
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Aabb::from_min_max(Vec3::new(-6.0, 0.0, -6.0), Vec3::new(6.0, 1.0, 6.0)),
            ))
            .id();
        let ring = quad(&mut world, Vec3::splat(800.0), true);
        world.entity_mut(root).add_child(ring);

        let (min, max) = aabb_from_points(&measurable(&mut world, root));
        assert_eq!(min, Vec3::new(-6.0, 0.0, -6.0));
        assert_eq!(max, Vec3::new(6.0, 1.0, 6.0));
    }

    /// Bevy puts an `Aabb` on every mesh entity, so geometry with nothing pruned must not
    /// union one in: a stale `Aabb` would widen the box.
    #[test]
    fn nothing_pruned_means_the_authored_aabb_is_not_consulted() {
        let mut world = world();
        let root = world
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                Aabb::from_min_max(Vec3::splat(-500.0), Vec3::splat(500.0)),
            ))
            .id();
        let child = quad(&mut world, Vec3::new(5.0, 0.0, 0.0), false);
        world.entity_mut(root).add_child(child);

        let (min, max) = aabb_from_points(&measurable(&mut world, root));
        assert_eq!(min.x, 4.0);
        assert_eq!(max.x, 6.0);
    }
}

/// The axis labels sit over one corner of every viewport. A viewport gesture is
/// suppressed whenever a node other than the viewport's own is under the pointer,
/// so a pickable label would turn that corner into a dead zone for box-select,
/// sculpt and paint strokes, region picks and measure confirms.
#[cfg(test)]
mod axis_label_tests {
    use super::*;

    #[test]
    fn axis_labels_are_not_pickable() {
        let mut app = App::new();
        app.add_systems(Update, ensure_axis_labels);
        let viewport = app.world_mut().spawn(SceneViewport).id();
        app.update();

        let labels = app
            .world()
            .entity(viewport)
            .get::<ViewportAxisLabels>()
            .expect("the viewport gets a label trio")
            .labels;
        for label in labels {
            let pickable = app
                .world()
                .entity(label)
                .get::<Pickable>()
                .expect("every axis label opts out of picking");
            assert!(
                !pickable.should_block_lower && !pickable.is_hoverable,
                "an axis label must be Pickable::IGNORE, or it dead-zones the viewport corner",
            );
        }
    }
}

/// `.bsn` saves strip `jackdaw_editor_core::*` markers (`SceneCamera`,
/// `SceneLight`, `SceneFogVolume`), so loaded scene entities only carry
/// `AstNodeRef` plus their Bevy components. Overlay gizmos must still match
/// them while ignoring `EditorEntity` cameras and lights.
#[cfg(test)]
mod scene_authored_gizmo_tests {
    use super::*;

    #[test]
    fn bsn_loaded_cameras_and_lights_match_gizmo_filters_while_editor_entities_do_not() {
        let mut world = World::new();
        let cam_ast_node = world.spawn_empty().id();
        let sun_ast_node = world.spawn_empty().id();

        let bsn_camera = world
            .spawn((
                Camera3d::default(),
                Visibility::Visible,
                jackdaw_bsn::AstNodeRef {
                    patches_entity: cam_ast_node,
                },
            ))
            .id();
        let template_camera = world
            .spawn((
                Camera3d::default(),
                Visibility::Visible,
                crate::entity_ops::SceneCamera,
            ))
            .id();
        let editor_camera = world
            .spawn((
                Camera3d::default(),
                Visibility::Visible,
                crate::EditorEntity,
            ))
            .id();

        let matched_cameras: Vec<Entity> = world
            .query_filtered::<Entity, CameraGizmoFilter>()
            .iter(&world)
            .collect();
        assert!(
            matched_cameras.contains(&bsn_camera),
            "a camera loaded from .bsn without SceneCamera must draw a camera gizmo",
        );
        assert!(
            matched_cameras.contains(&template_camera),
            "a newly spawned SceneCamera must draw a camera gizmo",
        );
        assert!(
            !matched_cameras.contains(&editor_camera),
            "editor-owned cameras must never draw a scene camera gizmo",
        );

        let bsn_sun = world
            .spawn((
                DirectionalLight::default(),
                jackdaw_bsn::AstNodeRef {
                    patches_entity: sun_ast_node,
                },
            ))
            .id();
        let editor_light = world
            .spawn((DirectionalLight::default(), crate::EditorEntity))
            .id();

        let matched_dir_lights: Vec<Entity> = world
            .query_filtered::<Entity, (
                With<DirectionalLight>,
                SceneAuthoredFilter<crate::entity_ops::SceneLight>,
            )>()
            .iter(&world)
            .collect();
        assert!(matched_dir_lights.contains(&bsn_sun));
        assert!(!matched_dir_lights.contains(&editor_light));
    }

    #[test]
    fn bsn_loaded_fog_volume_enables_volumetric_fog_on_viewport_camera() {
        let mut app = App::new();
        app.add_systems(Update, ensure_volumetric_fog);
        let ast_node = app.world_mut().spawn_empty().id();
        let viewport_cam = app.world_mut().spawn(MainViewportCamera).id();
        app.world_mut()
            .spawn((FogVolume::default(), crate::EditorEntity));
        app.update();
        assert!(
            !app.world().entity(viewport_cam).contains::<VolumetricFog>(),
            "an editor-owned fog volume must not touch viewport cameras",
        );

        app.world_mut().spawn((
            FogVolume::default(),
            jackdaw_bsn::AstNodeRef {
                patches_entity: ast_node,
            },
        ));
        app.update();
        assert!(
            app.world().entity(viewport_cam).contains::<VolumetricFog>(),
            "a .bsn-loaded fog volume without SceneFogVolume must enable VolumetricFog",
        );
    }
}
