//! The scene's light, its ambient and the sky's fog, through the commands
//! an agent sends: a new scene, a world opened, the sky tool, undo, a save.

use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::pbr::DistanceFog;
use std::f32::consts::FRAC_1_SQRT_2;

/// A workspace of its own for each test.
fn workspace(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gen-sun-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("skills")).unwrap();
    dir
}

/// The command app with the scene a new session starts with: the default
/// scene, made by the function the app runs, and nothing else.
fn new_scene(dir: &Path) -> (App, CommandLink) {
    let (mut app, link) = command_app(dir);
    app.world_mut()
        .run_system_once(setup_default_scene)
        .unwrap();
    app.update();
    (app, link)
}

/// [`new_scene`] with the sky plugin, as every mode of the app runs it.
fn sky_scene(dir: &Path) -> (App, CommandLink) {
    let (mut app, link) = new_scene(dir);
    app.add_plugins(crate::terrain::SkyPlugin);
    for _ in 0..3 {
        app.update();
    }
    (app, link)
}

/// Every directional light drawn: its name (none for an unnamed one), its
/// brightness in lux and the way its light travels, by name.
fn directional(app: &mut App) -> Vec<(Option<String>, f32, Vec3)> {
    let mut lights = app.world_mut().query::<(
        &DirectionalLight,
        &GlobalTransform,
        &Transform,
        Option<&Name>,
    )>();
    let mut out: Vec<_> = lights
        .iter(app.world())
        .map(|(light, global, local, name)| {
            // A light spawned this frame has no global transform yet.
            let beam = if *global == GlobalTransform::IDENTITY {
                *local.forward()
            } else {
                *global.forward()
            };
            (
                name.map(|n| n.as_str().to_string()),
                light.illuminance,
                beam,
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The ambient light drawn, as brightness and sRGB colour.
fn ambient(app: &App) -> Option<(f32, [f32; 3])> {
    let a = app.world().get_resource::<GlobalAmbientLight>()?;
    let c = a.color.to_srgba();
    Some((a.brightness, [c.red, c.green, c.blue]))
}

fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3)
}

/// How many 3D cameras draw fog.
fn fogged_cameras(app: &mut App) -> usize {
    let mut q = app
        .world_mut()
        .query_filtered::<Entity, (With<Camera3d>, With<DistanceFog>)>();
    q.iter(app.world()).count()
}

fn send_ok(link: &mut CommandLink, app: &mut App, cmd: GenCommand) -> GenResponse {
    let resp = link.send(app, cmd);
    assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
    resp
}

fn save(link: &mut CommandLink, app: &mut App, name: &str) -> String {
    match link.send(
        app,
        GenCommand::SaveWorld(SaveWorldCmd {
            name: name.into(),
            description: None,
            path: None,
        }),
    ) {
        GenResponse::WorldSaved { path, .. } => path,
        other => panic!("{other:?}"),
    }
}

fn load(link: &mut CommandLink, app: &mut App, path: &str) {
    let resp = link.send(
        app,
        GenCommand::LoadWorld {
            path: path.to_string(),
            clear: true,
        },
    );
    assert!(matches!(resp, GenResponse::WorldLoaded { .. }), "{resp:?}");
    for _ in 0..3 {
        app.update();
    }
}

fn read_world(dir: &str) -> wt::WorldManifest {
    let text = std::fs::read_to_string(Path::new(dir).join("world.ron")).unwrap();
    ron::from_str(&text).unwrap()
}

fn sky(args: serde_json::Value) -> GenCommand {
    GenCommand::SetSky(serde_json::from_value(args).unwrap())
}

fn light(args: serde_json::Value) -> GenCommand {
    GenCommand::SetLight(serde_json::from_value(args).unwrap())
}

fn cube(name: &str) -> GenCommand {
    GenCommand::SpawnPrimitive(SpawnPrimitiveCmd {
        name: name.into(),
        shape: PrimitiveShape::Cuboid,
        dimensions: Default::default(),
        position: [0.0, 0.5, 0.0],
        rotation_degrees: [0.0, 0.0, 0.0],
        scale: [1.0, 1.0, 1.0],
        color: [0.5, 0.5, 0.5, 1.0],
        metallic: 0.0,
        roughness: 0.8,
        emissive: [0.0, 0.0, 0.0, 0.0],
        alpha_mode: None,
        unlit: None,
        parent: None,
    })
}

/// A new scene carries its own day ambient, which a save writes: nothing
/// waits for the sky to light it.
#[test]
fn a_new_scene_carries_its_own_day_ambient() {
    let dir = workspace("ambient");
    let (mut app, mut link) = new_scene(&dir);
    let (brightness, colour) = ambient(&app).expect("the default scene sets an ambient light");
    assert_eq!(brightness, 300.0);
    assert!(close3(colour, [0.53, 0.81, 0.92]), "{colour:?}");
    let saved = save(&mut link, &mut app, "new_scene");
    let env = read_world(&saved).environment.expect("an environment");
    assert_eq!(env.ambient_intensity, Some(300.0));
}

/// A world whose file gives no ambient opens in Bevy's default, as the web
/// viewer and the Document viewer draw it, not in the last scene's; one
/// that gives the colour alone opens in its colour at the default
/// brightness.
#[test]
fn a_world_with_no_ambient_opens_in_the_default_one() {
    let dir = workspace("noambient");
    // No light plugin and no default scene: no ambient to save.
    let (mut app, mut link) = command_app(&dir);
    send_ok(&mut link, &mut app, cube("crate"));
    let bare = save(&mut link, &mut app, "bare");
    assert!(read_world(&bare).environment.is_none());

    send_ok(
        &mut link,
        &mut app,
        GenCommand::SetEnvironment(EnvironmentCmd {
            background_color: None,
            ambient_light: Some(50.0),
            ambient_color: Some([0.1, 0.1, 0.2, 1.0]),
        }),
    );
    app.update();
    assert_eq!(ambient(&app).unwrap().0, 50.0);
    load(&mut link, &mut app, &bare);
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 80.0, "Bevy's default, not the last scene's");
    assert!(close3(colour, [1.0, 1.0, 1.0]), "{colour:?}");

    // A file that gives the colour and no brightness: its colour, at 80.
    let mut tinted = read_world(&bare);
    tinted.environment = Some(wt::EnvironmentDef {
        ambient_color: Some([0.2, 0.4, 0.8, 1.0]),
        ..Default::default()
    });
    let folder = dir.join("tinted");
    std::fs::create_dir_all(&folder).unwrap();
    let text = ron::ser::to_string_pretty(&tinted, ron::ser::PrettyConfig::default()).unwrap();
    std::fs::write(folder.join("world.ron"), text).unwrap();
    load(&mut link, &mut app, &folder.to_string_lossy());
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 80.0);
    assert!(
        close3(colour, [0.2, 0.4, 0.8]),
        "the file's colour: {colour:?}"
    );
}

/// Fog a sky call drew belongs to the scene it was drawn on: opening a
/// world or clearing the scene takes it off every camera, and a camera
/// added afterwards draws none.
#[test]
fn opening_a_world_or_clearing_the_scene_takes_the_sky_fog_off() {
    let dir = workspace("fogoff");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(&mut link, &mut app, cube("crate"));
    let saved = save(&mut link, &mut app, "plain");

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    );
    app.update();
    assert_eq!(fogged_cameras(&mut app), 1, "the sunset draws its fog");
    load(&mut link, &mut app, &saved);
    assert_eq!(
        fogged_cameras(&mut app),
        0,
        "a world opened draws no fog it does not hold"
    );
    app.world_mut().spawn(Camera3d::default());
    app.update();
    app.update();
    assert_eq!(fogged_cameras(&mut app), 0, "a camera added afterwards");

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "overcast"})),
    );
    app.update();
    assert_eq!(fogged_cameras(&mut app), 2);
    send_ok(
        &mut link,
        &mut app,
        GenCommand::ClearScene {
            keep_camera: true,
            keep_lights: true,
        },
    );
    app.update();
    assert_eq!(fogged_cameras(&mut app), 0, "a cleared scene");
}

/// Replacing a light under its name keeps its id, so an id read before
/// still names it; undo brings the old light back under the same id.
#[test]
fn set_light_keeps_the_id_of_the_light_it_replaces() {
    let dir = workspace("keepid");
    let (mut app, mut link) = new_scene(&dir);
    let id_of = |app: &App, name: &str| {
        let registry = app.world().resource::<NameRegistry>();
        registry.get_id(registry.get_entity(name).unwrap()).unwrap()
    };
    assert_eq!(id_of(&app, "main_light"), wt::EntityId(3));
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({"name": "fill", "intensity": 2000.0})),
    );
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({"name": "main_light", "intensity": 5000.0})),
    );
    app.update();
    assert_eq!(
        id_of(&app, "main_light"),
        wt::EntityId(3),
        "the replaced light's id"
    );
    assert_eq!(id_of(&app, "fill"), wt::EntityId(4));
    let lux = |app: &mut App| {
        directional(app)
            .into_iter()
            .find(|(n, ..)| n.as_deref() == Some("main_light"))
            .unwrap()
            .1
    };
    assert_eq!(lux(&mut app), 5000.0);

    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    assert_eq!(id_of(&app, "main_light"), wt::EntityId(3));
    assert_eq!(lux(&mut app), 10_000.0, "the old light is back");
    send_ok(&mut link, &mut app, GenCommand::Redo);
    app.update();
    assert_eq!(id_of(&app, "main_light"), wt::EntityId(3));
    assert_eq!(lux(&mut app), 5000.0);
}

/// A world folder of `entities`, written as a save writes it.
fn world_of(dir: &Path, name: &str, entities: serde_json::Value) -> String {
    let mut manifest = wt::WorldManifest::new(name);
    manifest.entities = serde_json::from_value(entities).unwrap();
    let folder = dir.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let text = ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default()).unwrap();
    std::fs::write(folder.join("world.ron"), text).unwrap();
    folder.to_string_lossy().into_owned()
}

/// Open a world of a shaped entity with a directional light, a directional
/// light under a parent, and an entity drawn by a mesh file, then put a
/// directional light on that one as an op's light patch does (a file's
/// entity with both is drawn as a light alone): none is the scene's sun.
fn open_no_root_sun(link: &mut CommandLink, app: &mut App, dir: &Path) {
    let world = no_root_sun(dir);
    load(link, app, &world);
    let lamp = entity_named(app, "lamp");
    let mut record = app
        .world()
        .get::<crate::gen3d::extras::Authored>(lamp)
        .unwrap()
        .clone();
    record.entity.light = Some(wt::LightDef {
        light_type: wt::LightType::Directional,
        intensity: 600.0,
        direction: Some([0.0, -1.0, 1.0]),
        ..Default::default()
    });
    app.world_mut().entity_mut(lamp).insert((
        record,
        DirectionalLight {
            illuminance: 600.0,
            ..default()
        },
    ));
    app.update();
}

fn no_root_sun(dir: &Path) -> String {
    world_of(
        dir,
        "no_root_sun",
        serde_json::json!([
            {"id": 2, "name": "orb", "shape": {"Sphere": {"radius": 0.5}},
             "light": {"light_type": "directional", "intensity": 500.0}},
            {"id": 3, "name": "arm", "transform": {"position": [2.0, 3.0, 0.0]}},
            {"id": 4, "name": "torch", "parent": 3,
             "light": {"light_type": "directional", "intensity": 700.0,
                       "direction": [1.0, -1.0, 0.0]}},
            {"id": 5, "name": "lamp", "mesh_asset": {"path": "models/lamp.glb"}}
        ]),
    )
}

fn the(app: &mut App, name: &str) -> (f32, Vec3) {
    directional(app)
        .into_iter()
        .find(|(n, ..)| n.as_deref() == Some(name))
        .map(|(_, lux, beam)| (lux, beam))
        .unwrap_or_else(|| panic!("no light named {name}: {:?}", directional(app)))
}

fn beam_is(beam: Vec3, want: [f32; 3], what: &str) {
    assert!(
        beam.abs_diff_eq(Vec3::from_array(want).normalize(), 1e-3),
        "{what}: the beam is {beam:.4}, not {:.4}",
        Vec3::from_array(want).normalize()
    );
}

/// A new session draws only the scene's own light: no second sun, no fog,
/// the scene's own ambient, in every mode the sky plugin runs in.
#[test]
fn the_sky_draws_nothing_until_it_is_asked() {
    let dir = workspace("quiet");
    let (mut app, _link) = sky_scene(&dir);
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("main_light"));
    assert_eq!(lights[0].1, 10_000.0);
    assert_eq!(fogged_cameras(&mut app), 0);
    assert_eq!(ambient(&app).unwrap().0, 300.0);
}

/// The sky turns and brightens the scene's own sun, the lowest-id root
/// directional light, by the format's compass; it keeps the light's colour
/// and shadows and leaves every other light as it was.
#[test]
fn the_sky_drives_the_scenes_own_sun() {
    let dir = workspace("drive");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "fill", "intensity": 2000.0, "direction": [1.0, -1.0, 0.0]}),
        ),
    );
    app.update();
    let fill = the(&mut app, "fill");
    for (preset, beam, lux) in [
        ("day", [0.0, -0.8660, -0.5], 10_000.0),
        ("sunset", [0.9962, -0.0872, 0.0], 8_000.0),
        ("night", [0.0, 0.1736, 0.9848], 0.0),
        ("overcast", [0.0, -FRAC_1_SQRT_2, -FRAC_1_SQRT_2], 3_000.0),
    ] {
        send_ok(
            &mut link,
            &mut app,
            sky(serde_json::json!({"preset": preset})),
        );
        app.update();
        assert_eq!(
            directional(&mut app).len(),
            2,
            "{preset}: {:?}",
            directional(&mut app)
        );
        let (drawn_lux, drawn) = the(&mut app, "main_light");
        assert_eq!(drawn_lux, lux, "{preset}");
        beam_is(drawn, beam, preset);
        assert_eq!(the(&mut app, "fill"), fill, "{preset}: the other light");
    }
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day", "sun_altitude": 30.0, "sun_azimuth": 90.0})),
    );
    app.update();
    beam_is(
        the(&mut app, "main_light").1,
        [-0.8660, -0.5, 0.0],
        "altitude 30, azimuth 90",
    );
    let light = app
        .world()
        .get::<DirectionalLight>(entity_named(&app, "main_light"))
        .unwrap();
    let c = light.color.to_srgba();
    assert!(close3([c.red, c.green, c.blue], [1.0, 0.95, 0.9]), "{c:?}");
    assert!(light.shadow_maps_enabled);
}

/// A sun whose shadows are off keeps them off when the sky drives it, and
/// keeps its colour.
#[test]
fn a_driven_sun_keeps_its_shadows_off() {
    let dir = workspace("noshadow");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({
            "name": "main_light", "intensity": 9000.0, "direction": [0.3, -0.7, 0.2],
            "shadows": false, "color": [1.0, 0.5, 0.25, 1.0]
        })),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day"})),
    );
    app.update();
    app.update();
    let e = entity_named(&app, "main_light");
    let light = app.world().get::<DirectionalLight>(e).unwrap();
    assert!(!light.shadow_maps_enabled, "shadows stay off");
    let c = light.color.to_srgba();
    assert!(close3([c.red, c.green, c.blue], [1.0, 0.5, 0.25]), "{c:?}");
    assert_eq!(light.illuminance, 10_000.0);
}

/// A directional light on a shape, under a parent or on a mesh file is
/// never the sun: the sky leaves it as it was, and draws no unnamed light
/// beside it.
#[test]
fn a_shaped_or_parented_light_is_never_driven() {
    let dir = workspace("noroot");
    let (mut app, mut link) = sky_scene(&dir);
    open_no_root_sun(&mut link, &mut app, &dir);
    let (orb, torch, lamp) = (
        the(&mut app, "orb"),
        the(&mut app, "torch"),
        the(&mut app, "lamp"),
    );
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    );
    app.update();
    assert_eq!(the(&mut app, "orb"), orb);
    assert_eq!(the(&mut app, "torch"), torch);
    assert_eq!(the(&mut app, "lamp"), lamp, "a light on a mesh file");
    let lights = directional(&mut app);
    assert!(lights.iter().all(|(n, ..)| n.is_some()), "{lights:?}");
}

/// A world opened and a sky asked for in the same frame leave one sun: the
/// world's, driven.
#[test]
fn a_world_and_a_sky_in_one_frame_leave_one_sun() {
    let dir = workspace("oneframe");
    let (mut app, mut link) = sky_scene(&dir);
    let world = world_of(
        &dir,
        "lit",
        serde_json::json!([
            {"id": 2, "name": "sun", "transform": {"position": [0.0, 30.0, 0.0]},
             "light": {"light_type": "directional", "intensity": 9000.0,
                       "direction": [-0.4, -1.0, -0.35]}}
        ]),
    );
    link.tx
        .send(GenCommand::LoadWorld {
            path: world,
            clear: true,
        })
        .unwrap();
    link.tx
        .send(sky(serde_json::json!({"preset": "night"})))
        .unwrap();
    app.update();
    for _ in 0..2 {
        let resp = link.rx.try_recv().expect("both answered in the frame");
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
    }
    app.update();
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("sun"));
    assert_eq!(lights[0].1, 0.0);
    beam_is(lights[0].2, [0.0, 0.1736, 0.9848], "night");
}

/// The answer names the light the sky drove, its id and its brightness
/// before and after, and the ambient it set.
#[test]
fn the_sky_answer_names_the_sun_it_drove() {
    let dir = workspace("answer");
    let (mut app, mut link) = sky_scene(&dir);
    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "night"})),
    ) {
        GenResponse::SkySet {
            sun: Some(sun),
            ambient,
            fog,
        } => {
            assert_eq!(sun.name, "main_light");
            assert_eq!(sun.id, 3);
            assert_eq!((sun.lux_before, sun.lux_after), (10_000.0, 0.0));
            assert_eq!(ambient, 50.0);
            assert!(!fog);
        }
        other => panic!("{other:?}"),
    }
}

/// The sky's direction is saved through the app's own save, which writes
/// what was authored where the scene agrees with it: a light set with no
/// direction still saves the beam the sky gave it, and opens with it.
#[test]
fn a_saved_world_keeps_the_skys_direction() {
    let dir = workspace("savedir");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({"name": "main_light", "intensity": 10000.0})),
    );
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day", "sun_altitude": 30.0, "sun_azimuth": 90.0})),
    );
    let saved = save(&mut link, &mut app, "east");
    let file = read_world(&saved);
    let main = file
        .entities
        .iter()
        .find(|e| e.name.as_str() == "main_light")
        .unwrap();
    let direction = main.light.as_ref().unwrap().direction.expect("a direction");
    beam_is(Vec3::from_array(direction), [-0.8660, -0.5, 0.0], "saved");

    let (mut again, mut link2) = sky_scene(&workspace("savedir2"));
    load(&mut link2, &mut again, &saved);
    let lights = directional(&mut again);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].1, 10_000.0);
    beam_is(lights[0].2, [-0.8660, -0.5, 0.0], "opened");
}

/// A sun a behavior moves is saved from its record, not from the pose a
/// tick left: the record takes the sky's turn as well as its direction, so
/// the saved rotation shines along the saved direction.
#[test]
fn a_saved_animated_sun_keeps_its_rotation_with_its_direction() {
    let dir = workspace("savebob");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 9000.0, "direction": [0.3, -0.7, 0.2]}),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        GenCommand::AddBehavior(
            serde_json::from_value(
                serde_json::json!({"entity": "main_light", "behavior": {"type": "bob"}}),
            )
            .unwrap(),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day"})),
    );
    app.update();
    app.update();
    let saved = save(&mut link, &mut app, "bob");
    let file = read_world(&saved);
    let main = file
        .entities
        .iter()
        .find(|e| e.name.as_str() == "main_light")
        .unwrap();
    assert!(!main.behaviors.is_empty(), "saved as animated");
    let direction = main.light.as_ref().unwrap().direction.expect("a direction");
    beam_is(Vec3::from_array(direction), [0.0, -0.8660, -0.5], "day");
    let rotation = localgpt_world_bevy::transform(&main.transform);
    beam_is(*rotation.forward(), direction, "the saved rotation");
}
