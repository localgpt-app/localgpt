//! The scene's light, its ambient and the sky's fog, through the commands
//! an agent sends: a new scene, a world opened, the sky tool, undo, a save.

use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::pbr::DistanceFog;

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
