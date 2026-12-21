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
/// viewer and the Document viewer draw it, not in the last scene's.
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

/// Replacing a light under its name keeps its id, so what names the light
/// by id (the sky's choice of sun among them) still means it; undo brings
/// the old light back under the same id.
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
/// world's, driven. The sky call waits for the next frame, where the world
/// is drawn.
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
    let resp = link.rx.try_recv().expect("the load answered in its frame");
    assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
    assert!(link.rx.try_recv().is_err(), "the sky waits a frame");
    app.update();
    let resp = link.rx.try_recv().expect("the sky answered next frame");
    assert!(
        matches!(resp, GenResponse::SkySet { sun: Some(_), .. }),
        "{resp:?}"
    );
    app.update();
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("sun"));
    assert_eq!(lights[0].1, 0.0);
    beam_is(lights[0].2, [0.0, 0.1736, 0.9848], "night");
}

/// Send `cmds` before one update, and let the app answer them all.
fn send_in_one_frame(link: &mut CommandLink, app: &mut App, cmds: Vec<GenCommand>) {
    let n = cmds.len();
    for cmd in cmds {
        link.tx.send(cmd).unwrap();
    }
    let mut answered = 0;
    for _ in 0..(n + 4) {
        app.update();
        while let Ok(resp) = link.rx.try_recv() {
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
            answered += 1;
        }
    }
    assert_eq!(answered, n, "every command answered");
}

/// A call sent in the same frame as a sky call, after it, sees what the
/// sky did: `sunset`, then an altitude alone, keeps sunset's brightness,
/// azimuth, ambient and fog, and the second call's undo goes back to the
/// sunset.
#[test]
fn a_call_after_a_sky_call_in_one_frame_sees_the_sky() {
    let (mut app, mut link) = sky_scene(&workspace("twocalls"));
    send_in_one_frame(
        &mut link,
        &mut app,
        vec![
            sky(serde_json::json!({"preset": "sunset"})),
            sky(serde_json::json!({"sun_altitude": 10.0})),
        ],
    );
    let (lux, beam) = the(&mut app, "main_light");
    assert_eq!(lux, 8_000.0, "sunset's brightness");
    beam_is(
        beam,
        [0.9848, -0.1736, 0.0],
        "altitude 10, sunset's azimuth",
    );
    assert_eq!(ambient(&app).unwrap().0, 400.0);
    assert_eq!(fogged_cameras(&mut app), 1);

    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    app.update();
    let (lux, beam) = the(&mut app, "main_light");
    assert_eq!(lux, 8_000.0);
    beam_is(beam, [0.9962, -0.0872, 0.0], "back to the sunset");
    assert_eq!(fogged_cameras(&mut app), 1);
}

/// A world opened in the same frame as a sky call, after it, draws no fog
/// of the sky's.
#[test]
fn a_world_opened_after_a_sky_call_in_one_frame_draws_no_fog() {
    let dir = workspace("skyload");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(&mut link, &mut app, cube("crate"));
    let saved = save(&mut link, &mut app, "plain");
    send_in_one_frame(
        &mut link,
        &mut app,
        vec![
            sky(serde_json::json!({"preset": "sunset"})),
            GenCommand::LoadWorld {
                path: saved,
                clear: true,
            },
        ],
    );
    assert_eq!(fogged_cameras(&mut app), 0);
}

/// The scene as the frame tests compare it: every directional light (name,
/// lux, beam), the ambient as held, the sky's fog, and how many cameras
/// draw it.
fn scene_now(app: &mut App) -> String {
    let lights = directional(app);
    let fogged = fogged_cameras(app);
    let fog = app
        .world()
        .get_resource::<crate::terrain::SkyFog>()
        .cloned();
    format!(
        "{lights:?} | {:?} | {fog:?} | {fogged}",
        ambient_as_held(app)
    )
}

/// What `cmds` leave when sent in one frame and when sent a frame each, in
/// a lit scene that `before` set up first, and what one undo then leaves:
/// `read` of each, after the whole scene is held equal between the runs.
fn one_frame_and_two<T>(
    tag: &str,
    before: impl Fn() -> Vec<GenCommand>,
    cmds: impl Fn() -> Vec<GenCommand>,
    read: impl Fn(&mut App) -> T,
) -> (T, T) {
    let mut runs = Vec::new();
    for one_frame in [true, false] {
        let (mut app, mut link) = lit_scene(&format!("{tag}-{one_frame}"));
        for cmd in before() {
            send_ok(&mut link, &mut app, cmd);
            app.update();
            app.update();
        }
        if one_frame {
            send_in_one_frame(&mut link, &mut app, cmds());
        } else {
            for cmd in cmds() {
                send_ok(&mut link, &mut app, cmd);
                app.update();
                app.update();
            }
        }
        app.update();
        app.update();
        let after = (scene_now(&mut app), read(&mut app));
        send_ok(&mut link, &mut app, GenCommand::Undo);
        app.update();
        app.update();
        runs.push((after, (scene_now(&mut app), read(&mut app))));
    }
    let ((after_one, undone_one), (after_two, undone_two)) = (runs.remove(0), runs.remove(0));
    assert_eq!(after_one.0, after_two.0, "{tag}: one frame and two");
    assert_eq!(undone_one.0, undone_two.0, "{tag}: one undo after each");
    (after_one.1, undone_one.1)
}

fn environment(brightness: f32, colour: [f32; 4]) -> GenCommand {
    GenCommand::SetEnvironment(EnvironmentCmd {
        background_color: None,
        ambient_light: Some(brightness),
        ambient_color: Some(colour),
    })
}

/// A sky call sent in the frame of an environment call, after it, reads the
/// ambient that call set: a brightness alone keeps its red, and one undo
/// gives the environment call's ambient back.
#[test]
fn a_sky_call_after_an_environment_call_in_one_frame_reads_its_ambient() {
    let (after, undone) = one_frame_and_two(
        "envsky",
        Vec::new,
        || {
            vec![
                environment(500.0, [1.0, 0.0, 0.0, 1.0]),
                sky(serde_json::json!({"ambient_intensity": 0.2})),
            ]
        },
        |app| ambient(app).unwrap(),
    );
    assert_eq!(after.0, 200.0);
    assert!(close3(after.1, [1.0, 0.0, 0.0]), "{after:?}");
    assert_eq!(undone.0, 500.0);
    assert!(close3(undone.1, [1.0, 0.0, 0.0]), "{undone:?}");
}

/// A sky call sent in the frame of an undo, after it, reads the fog the
/// undo put back: the undone fog stays off, and the call's distance goes
/// over the default fog.
#[test]
fn a_sky_call_after_an_undo_in_one_frame_reads_the_fog_it_put_back() {
    let fog = |app: &mut App| {
        let f = app.world().resource::<crate::terrain::SkyFog>().clone();
        (f.enabled, f.color, f.start, f.end, fogged_cameras(app))
    };
    let (after, undone) = one_frame_and_two(
        "undofog",
        || {
            vec![sky(
                serde_json::json!({"fog_enabled": true, "fog_color": "#112233", "fog_start": 7.0}),
            )]
        },
        || vec![GenCommand::Undo, sky(serde_json::json!({"fog_end": 90.0}))],
        fog,
    );
    let none = crate::terrain::SkyFog::default();
    assert_eq!(after, (false, none.color, 50.0, 90.0, 0));
    assert_eq!(undone, (false, none.color, 50.0, 200.0, 0));
}

/// A sky call sent in the frame of an undo, after it, reads the ambient the
/// undo put back: a colour alone keeps the brightness from before the
/// undone call.
#[test]
fn a_sky_call_after_an_undo_in_one_frame_reads_the_ambient_it_put_back() {
    let (after, undone) = one_frame_and_two(
        "undoamb",
        || vec![sky(serde_json::json!({"ambient_intensity": 0.9}))],
        || {
            vec![
                GenCommand::Undo,
                sky(serde_json::json!({"ambient_color": "#336699"})),
            ]
        },
        |app| ambient(app).unwrap(),
    );
    assert_eq!(after.0, 127.0);
    assert!(close3(after.1, [0.2, 0.4, 0.6]), "{after:?}");
    assert_eq!(undone.0, 127.0);
    assert!(close3(undone.1, [0.3, 0.6, 0.9]), "{undone:?}");
}

/// A light set and a sky call in one frame end as in two: the sky drives
/// the light as set, which keeps its colour and its shadows off, and a save
/// writes the same light.
#[test]
fn a_light_and_a_sky_call_in_one_frame_end_as_in_two() {
    let mut runs = Vec::new();
    for one_frame in [true, false] {
        let dir = workspace(&format!("lightsky-{one_frame}"));
        let (mut app, mut link) = sky_scene(&dir);
        let cmds = || {
            vec![
                light(serde_json::json!({
                    "name": "main_light", "intensity": 9000.0, "color": [1.0, 0.5, 0.25, 1.0],
                    "shadows": false, "direction": [0.3, -0.7, 0.2]
                })),
                sky(serde_json::json!({"preset": "sunset"})),
            ]
        };
        if one_frame {
            send_in_one_frame(&mut link, &mut app, cmds());
        } else {
            for cmd in cmds() {
                send_ok(&mut link, &mut app, cmd);
                app.update();
                app.update();
            }
        }
        app.update();
        app.update();
        let e = entity_named(&mut app, "main_light");
        let drawn = app.world().get::<DirectionalLight>(e).unwrap();
        let (colour, shadows) = (drawn.color.to_srgba(), drawn.shadow_maps_enabled);
        assert!(
            close3([colour.red, colour.green, colour.blue], [1.0, 0.5, 0.25]),
            "{colour:?}"
        );
        assert!(!shadows, "shadows stay off");
        let saved = read_world(&save(&mut link, &mut app, "lit"));
        let main = saved
            .entities
            .iter()
            .find(|e| e.name.as_str() == "main_light")
            .unwrap()
            .clone();
        runs.push((
            scene_now(&mut app),
            serde_json::to_string(&main.light).unwrap(),
            serde_json::to_string(&main.transform).unwrap(),
        ));
    }
    assert_eq!(runs[0], runs[1]);
}

/// A sun turned and an altitude given in one frame end as in two: the
/// altitude keeps the azimuth the turn gave.
#[test]
fn a_turned_sun_and_an_altitude_in_one_frame_end_as_in_two() {
    let turn = || {
        GenCommand::ModifyEntity(
            serde_json::from_value(
                serde_json::json!({"name": "main_light", "rotation_degrees": [-20.0, 100.0, 0.0]}),
            )
            .unwrap(),
        )
    };
    let (after, _) = one_frame_and_two(
        "turnsky",
        Vec::new,
        || vec![turn(), sky(serde_json::json!({"sun_altitude": 30.0}))],
        |app| the(app, "main_light").1,
    );
    assert!((after.y + 0.5).abs() < 1e-4, "altitude 30: {after}");
}

/// The hold's real path: a world the app opens (`GenInitialWorld`, as its
/// Open…, a document or `--world` set it) and an agent's sky call in the
/// same frame. The frame answers nothing, since the opening is the app's
/// and its answer is logged; the sky call is answered the next frame, as a
/// reply, and drives the opened world's own sun, the only light.
#[test]
fn a_sky_call_in_the_frame_the_app_opens_a_world_lands_on_that_world() {
    let dir = workspace("app-open");
    let (mut app, mut link) = sky_scene(&dir);
    let world = world_of(
        &dir,
        "opened",
        serde_json::json!([
            {"id": 2, "name": "file_sun", "transform": {"position": [0.0, 30.0, 0.0]},
             "light": {"light_type": "directional", "intensity": 9000.0,
                       "direction": [0.3, -0.7, 0.2]}}
        ]),
    );
    app.world_mut().resource_mut::<GenInitialWorld>().path = Some(world);
    link.tx
        .send(sky(serde_json::json!({"sun_intensity": 0.5})))
        .unwrap();
    app.update();
    assert!(
        link.rx.try_recv().is_err(),
        "the opening is not answered, and the sky waits a frame"
    );
    app.update();
    match link.rx.try_recv() {
        Ok(GenResponse::SkySet { sun: Some(sun), .. }) => {
            assert_eq!(sun.name, "file_sun");
            assert!(!sun.added);
            assert_eq!(sun.lux_after, 5_000.0);
        }
        other => panic!("{other:?}"),
    }
    app.update();
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("file_sun"));
    assert_eq!(lights[0].1, 5_000.0);
    assert!(link.rx.try_recv().is_err(), "one answer, once");
}

/// A held sky call goes before the commands behind it, and the answers
/// keep the order of the commands: an environment call, a sky call and
/// another environment call in one frame are answered in that order and
/// end as the three sent a frame each, in the last call's ambient.
#[test]
fn a_held_sky_call_goes_before_the_commands_behind_it() {
    let cmds = || {
        vec![
            environment(500.0, [1.0, 0.0, 0.0, 1.0]),
            sky(serde_json::json!({"ambient_intensity": 0.2})),
            environment(700.0, [0.0, 0.0, 1.0, 1.0]),
        ]
    };
    let (mut app, mut link) = lit_scene("held-order");
    for cmd in cmds() {
        link.tx.send(cmd).unwrap();
    }
    let mut answers = Vec::new();
    for _ in 0..6 {
        app.update();
        while let Ok(resp) = link.rx.try_recv() {
            answers.push(resp);
        }
    }
    assert!(
        matches!(
            answers.as_slice(),
            [
                GenResponse::EnvironmentSet,
                GenResponse::SkySet { .. },
                GenResponse::EnvironmentSet
            ]
        ),
        "{answers:?}"
    );
    let one_frame = scene_now(&mut app);

    let (mut app, mut link) = lit_scene("held-order-three");
    for cmd in cmds() {
        send_ok(&mut link, &mut app, cmd);
        app.update();
        app.update();
    }
    assert_eq!(one_frame, scene_now(&mut app), "one frame and three");
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 700.0);
    assert!(close3(colour, [0.0, 0.0, 1.0]), "{colour:?}");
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
            assert!(!sun.added);
            assert_eq!((sun.lux_before, sun.lux_after), (10_000.0, 0.0));
            assert!(!sun.above_horizon);
            assert_eq!(ambient, Some(50.0));
            assert_eq!(fog, Some(false));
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

/// One undo takes back a whole sky call: the light's brightness, colour,
/// shadows, position and direction, the ambient, and the cameras' fog;
/// redo gives the sky again. The call marks the light and the world's
/// settings changed.
#[test]
fn one_undo_takes_back_a_whole_sky_call() {
    let dir = workspace("undo");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({
            "name": "main_light", "intensity": 90000.0, "color": [1.0, 0.95, 0.85, 1.0],
            "shadows": true, "direction": [-0.3, -0.8, -0.2]
        })),
    );
    app.update();
    app.world_mut().resource_mut::<DirtyTracker>().clear();
    let undos = app.world().resource::<UndoStack>().history.undo_count();
    let sky_before = app.world().resource::<crate::terrain::SkyFog>().enabled;

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    );
    app.update();
    assert_eq!(
        app.world().resource::<UndoStack>().history.undo_count(),
        undos + 1,
        "one entry"
    );
    let dirty = app.world().resource::<DirtyTracker>();
    assert!(dirty.is_dirty(&wt::EntityId(3)) && dirty.world_meta_dirty);
    assert_eq!(fogged_cameras(&mut app), 1);

    let check_light = |app: &mut App, lux: f32, beam: [f32; 3], what: &str| {
        let (drawn_lux, drawn) = the(app, "main_light");
        assert_eq!(drawn_lux, lux, "{what}");
        beam_is(drawn, beam, what);
        let e = entity_named(app, "main_light");
        let light = app.world().get::<DirectionalLight>(e).unwrap();
        let c = light.color.to_srgba();
        assert!(
            close3([c.red, c.green, c.blue], [1.0, 0.95, 0.85]),
            "{what}: {c:?}"
        );
        assert!(light.shadow_maps_enabled, "{what}");
        let at = app.world().get::<Transform>(e).unwrap().translation;
        assert!(
            at.abs_diff_eq(Vec3::new(0.0, 10.0, 0.0), 1e-4),
            "{what}: {at}"
        );
        assert_eq!(directional(app).len(), 1, "{what}");
    };

    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    app.update();
    check_light(&mut app, 90_000.0, [-0.3, -0.8, -0.2], "undone");
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 300.0);
    assert!(close3(colour, [0.53, 0.81, 0.92]), "{colour:?}");
    assert_eq!(fogged_cameras(&mut app), 0, "the fog went with the undo");
    assert_eq!(
        app.world().resource::<crate::terrain::SkyFog>().enabled,
        sky_before
    );

    send_ok(&mut link, &mut app, GenCommand::Redo);
    app.update();
    app.update();
    check_light(&mut app, 8_000.0, [0.9962, -0.0872, 0.0], "redone");
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 400.0);
    assert!(close3(colour, [1.0, 0.6, 0.3]), "{colour:?}");
    assert_eq!(fogged_cameras(&mut app), 1, "the fog came back");
}

/// A sky undone, then another edit: the edit cuts the history after it,
/// and with it the sky that edit's place last held, so undoing and redoing
/// the new edit never brings the old sky's fog back.
#[test]
fn an_edit_after_an_undone_sky_cuts_its_fog_from_the_history() {
    let dir = workspace("cutfog");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    );
    app.update();
    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    app.update();
    assert_eq!(fogged_cameras(&mut app), 0, "the sky undone");
    send_ok(&mut link, &mut app, cube("box"));
    app.update();
    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    app.update();
    assert_eq!(fogged_cameras(&mut app), 0, "the cube undone");
    send_ok(&mut link, &mut app, GenCommand::Redo);
    app.update();
    app.update();
    assert_eq!(fogged_cameras(&mut app), 0, "the cube redone");
}

/// A hidden sun the sky turns stays hidden: in the record the call
/// writes, in a save, and after an undo and a redo.
#[test]
fn a_hidden_sun_turned_by_the_sky_stays_hidden() {
    let dir = workspace("hidden-sun");
    let (mut app, mut link) = sky_scene(&dir);
    let world = world_of(
        &dir,
        "hidden",
        serde_json::json!([
            {"id": 2, "name": "dim_sun",
             "transform": {"position": [0.0, 30.0, 0.0], "visible": false},
             "light": {"light_type": "directional", "intensity": 9000.0,
                       "direction": [0.3, -0.7, 0.2]}}
        ]),
    );
    load(&mut link, &mut app, &world);
    let hidden = |app: &App| {
        let e = entity_named(app, "dim_sun");
        let record = app
            .world()
            .get::<crate::gen3d::extras::Authored>(e)
            .map(|r| r.entity.transform.visible);
        (
            app.world().get::<Visibility>(e) == Some(&Visibility::Hidden),
            record,
        )
    };
    assert_eq!(hidden(&app), (true, Some(false)), "opened hidden");
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    app.update();
    assert_eq!(hidden(&app), (true, Some(false)), "turned");
    let saved = save(&mut link, &mut app, "hidden-saved");
    let file = read_world(&saved);
    let sun = file
        .entities
        .iter()
        .find(|e| e.name.as_str() == "dim_sun")
        .unwrap();
    assert!(!sun.transform.visible, "saved hidden");
    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    app.update();
    assert_eq!(hidden(&app), (true, Some(false)), "undone");
    send_ok(&mut link, &mut app, GenCommand::Redo);
    app.update();
    app.update();
    assert_eq!(hidden(&app), (true, Some(false)), "redone");
}

/// A preset sets the values it names, whatever the scene held; a call
/// with no preset, or `custom`, changes only what it names and reads the
/// rest from the scene: the other angle from the sun, the ambient, the fog.
#[test]
fn a_call_without_a_preset_changes_only_what_it_names() {
    let dir = workspace("merge");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({"name": "main_light", "intensity": 90000.0})),
    );
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day"})),
    );
    app.update();
    assert_eq!(
        the(&mut app, "main_light").0,
        10_000.0,
        "day's sun, as a value"
    );

    send_ok(
        &mut link,
        &mut app,
        sky(
            serde_json::json!({"preset": "sunset", "sun_altitude": 40.0, "sun_azimuth": 90.0, "sun_intensity": 1.0}),
        ),
    );
    send_ok(
        &mut link,
        &mut app,
        GenCommand::SetEnvironment(EnvironmentCmd {
            background_color: None,
            ambient_light: Some(120.0),
            ambient_color: Some([1.0, 1.0, 1.0, 1.0]),
        }),
    );
    app.update();
    assert_eq!(fogged_cameras(&mut app), 1);

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    let (lux, beam) = the(&mut app, "main_light");
    assert_eq!(lux, 10_000.0, "the brightness stays");
    beam_is(beam, [-0.8660, -0.5, 0.0], "the azimuth stays east");
    let (brightness, colour) = ambient(&app).unwrap();
    assert_eq!(brightness, 120.0, "the ambient stays");
    assert!(close3(colour, [1.0, 1.0, 1.0]), "{colour:?}");
    assert_eq!(fogged_cameras(&mut app), 1, "the fog stays");

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "custom", "sun_intensity": 0.5})),
    );
    app.update();
    let (lux, beam) = the(&mut app, "main_light");
    assert_eq!(lux, 5_000.0);
    beam_is(beam, [-0.8660, -0.5, 0.0], "custom keeps the angles");
    assert_eq!(ambient(&app).unwrap().0, 120.0);
}

/// Every directional light, by name, as bits: its brightness, its rotation
/// and its record as authored.
fn lights_as_bits(app: &mut App) -> Vec<(Option<String>, u32, [u32; 4], String)> {
    let mut q = app.world_mut().query::<(
        &DirectionalLight,
        &Transform,
        Option<&Name>,
        Option<&crate::gen3d::extras::Authored>,
    )>();
    let mut out: Vec<_> = q
        .iter(app.world())
        .map(|(light, t, name, record)| {
            let r = t.rotation;
            (
                name.map(|n| n.as_str().to_string()),
                light.illuminance.to_bits(),
                [r.x.to_bits(), r.y.to_bits(), r.z.to_bits(), r.w.to_bits()],
                format!("{:?}", record.map(|r| &r.entity)),
            )
        })
        .collect();
    out.sort();
    out
}

fn undo_count(app: &App) -> usize {
    app.world().resource::<UndoStack>().history.undo_count()
}

/// The ambient light as it is held: its brightness's bits and its colour.
fn ambient_as_held(app: &App) -> (u32, Color) {
    let a = app.world().resource::<GlobalAmbientLight>();
    (a.brightness.to_bits(), a.color)
}

/// A scene with an aimed sun, a second light and an ambient of its own.
fn lit_scene(tag: &str) -> (App, CommandLink) {
    let (mut app, mut link) = sky_scene(&workspace(tag));
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 9000.0, "direction": [0.3, -0.7, 0.2]}),
        ),
    );
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "fill", "intensity": 800.0, "direction": [0.0, -1.0, 1.0]}),
        ),
    );
    send_ok(
        &mut link,
        &mut app,
        GenCommand::SetEnvironment(EnvironmentCmd {
            background_color: None,
            ambient_light: Some(127.0),
            ambient_color: Some([0.3, 0.6, 0.9, 1.0]),
        }),
    );
    app.update();
    app.update();
    app.world_mut().resource_mut::<DirtyTracker>().clear();
    (app, link)
}

/// A call with no preset and no sun value leaves every light as it was
/// (brightness, rotation, record), marks none changed and adds none to a
/// scene with no sun; it makes one undo entry when it names the ambient or
/// the fog, which that undo puts back, and none when it names nothing.
#[test]
fn a_call_that_names_no_sun_leaves_every_light_as_it_was() {
    for (call, entries) in [
        (serde_json::json!({"fog_enabled": true}), 1),
        (serde_json::json!({"ambient_intensity": 0.2}), 1),
        (serde_json::json!({"preset": "custom"}), 0),
        (serde_json::json!({}), 0),
    ] {
        let (mut app, mut link) = lit_scene("nosun");
        let lights = lights_as_bits(&mut app);
        let (undos, held, fogged) = (
            undo_count(&app),
            ambient_as_held(&app),
            fogged_cameras(&mut app),
        );
        let resp = send_ok(&mut link, &mut app, sky(call.clone()));
        app.update();
        app.update();
        assert!(
            matches!(resp, GenResponse::SkySet { sun: None, .. }),
            "{call}: {resp:?}"
        );
        assert_eq!(lights_as_bits(&mut app), lights, "{call}: the lights");
        let dirty = app.world().resource::<DirtyTracker>();
        assert!(!dirty.is_dirty(&wt::EntityId(3)), "{call}: marked changed");
        assert_eq!(undo_count(&app), undos + entries, "{call}: undo entries");
        if call.get("ambient_intensity").is_none() {
            assert_eq!(ambient_as_held(&app), held, "{call}: the ambient");
        }
        if call.get("fog_enabled").is_none() {
            assert_eq!(fogged_cameras(&mut app), fogged, "{call}: the fog");
        }
        if entries == 1 {
            send_ok(&mut link, &mut app, GenCommand::Undo);
            app.update();
            app.update();
            assert_eq!(lights_as_bits(&mut app), lights, "{call}: undone");
            assert_eq!(ambient_as_held(&app).0, held.0, "{call}: undone");
            assert_eq!(fogged_cameras(&mut app), fogged, "{call}: undone");
        }

        // The same call in a scene with no sun adds none.
        let (mut app, mut link) = sky_scene(&workspace("nosun-none"));
        send_ok(
            &mut link,
            &mut app,
            GenCommand::DeleteEntity {
                name: "main_light".into(),
            },
        );
        app.update();
        send_ok(&mut link, &mut app, sky(call.clone()));
        app.update();
        assert!(directional(&mut app).is_empty(), "{call}: a sun added");
    }
}

/// A fog value given alone changes that value of the fog there is: after
/// `sunset`, a colour keeps sunset's fog on, from 30 to 150 metres.
#[test]
fn a_fog_value_alone_keeps_the_rest_of_the_fog() {
    let (mut app, mut link) = lit_scene("fog-colour");
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"fog_color": "#112233"})),
    );
    app.update();
    let fog = app.world().resource::<crate::terrain::SkyFog>().clone();
    assert!(fog.enabled, "{fog:?}");
    assert_eq!((fog.start, fog.end), (30.0, 150.0), "{fog:?}");
    assert!(
        close3(fog.color, [17.0 / 255.0, 34.0 / 255.0, 51.0 / 255.0]),
        "the colour given: {fog:?}"
    );
    assert_eq!(fogged_cameras(&mut app), 1, "drawn");
}

/// Under the horizon, an azimuth alone leaves the sun's brightness and a
/// brightness alone applies the horizon: a light shining upward at 9000
/// lux keeps 9000 when only turned, and gives none, down, when given 0.5.
#[test]
fn under_the_horizon_only_an_azimuth_keeps_the_brightness() {
    let (mut app, mut link) = sky_scene(&workspace("upward"));
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 9000.0, "direction": [0.3, 0.7, 0.2]}),
        ),
    );
    app.update();
    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_azimuth": 90.0})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert_eq!(sun.lux_after, 9_000.0);
            assert!(!sun.above_horizon);
        }
        other => panic!("{other:?}"),
    }
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 9_000.0, "an azimuth alone");

    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_intensity": 0.5})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert_eq!(sun.lux_after, 0.0);
            assert!(!sun.above_horizon, "the answer says it is down");
        }
        other => panic!("{other:?}"),
    }
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 0.0, "a brightness alone");
}

/// An ambient value given alone leaves the other as it is held: a
/// brightness keeps the colour, and a colour keeps a brightness of 127,
/// which does not survive the sky's scale and back.
#[test]
fn an_ambient_value_alone_keeps_the_other() {
    let (mut app, mut link) = lit_scene("ambient-one");
    let held = ambient_as_held(&app);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"ambient_intensity": 0.2})),
    );
    app.update();
    assert_eq!(ambient_as_held(&app).1, held.1, "the colour");
    assert_eq!(ambient(&app).unwrap().0, 200.0);

    let (mut app, mut link) = lit_scene("ambient-colour");
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"ambient_color": "#336699"})),
    );
    app.update();
    assert_eq!(
        ambient_as_held(&app).0,
        127.0f32.to_bits(),
        "the brightness"
    );
}

/// An altitude alone keeps the compass direction the sun shines from: the
/// beam [0.3, −0.7, 0.2] raised to 30° is (0.7206, −0.5, 0.4804).
#[test]
fn an_altitude_alone_keeps_the_azimuth() {
    let (mut app, mut link) = lit_scene("keep-azimuth");
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    beam_is(
        the(&mut app, "main_light").1,
        [0.7206, -0.5, 0.4804],
        "the same azimuth, 30° up",
    );
}

/// A sun a look-at behavior turns is drawn away from its record's rest
/// pose: an altitude alone reads the azimuth from the light as drawn, and
/// the record takes the beam it gives.
#[test]
fn an_animated_sun_reads_its_other_angle_from_the_light_as_drawn() {
    let (mut app, mut link) = lit_scene("look-at");
    send_ok(&mut link, &mut app, cube("target"));
    app.update();
    send_ok(
        &mut link,
        &mut app,
        GenCommand::ModifyEntity(
            serde_json::from_value(
                serde_json::json!({"name": "target", "position": [-40.0, 0.0, -10.0]}),
            )
            .unwrap(),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        GenCommand::AddBehavior(
            serde_json::from_value(serde_json::json!({
                "entity": "main_light",
                "behavior": {"type": "look_at", "target": "target"}
            }))
            .unwrap(),
        ),
    );
    app.add_systems(Update, crate::gen3d::behaviors::behavior_tick);
    for _ in 0..3 {
        app.update();
    }
    // The compass direction a beam comes from, clockwise from north at −Z.
    let azimuth = |beam: Vec3| (-beam.x).atan2(beam.z).to_degrees().rem_euclid(360.0);
    let drawn = azimuth(the(&mut app, "main_light").1);
    let rest = azimuth(Vec3::new(0.3, -0.7, 0.2));
    let apart = (drawn - rest).abs().min(360.0 - (drawn - rest).abs());
    assert!(
        apart > 20.0,
        "drawn {drawn}, rest {rest}: the behavior turns it"
    );

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    let e = entity_named(&app, "main_light");
    let record = app
        .world()
        .get::<crate::gen3d::extras::Authored>(e)
        .unwrap();
    let direction = record.entity.light.as_ref().unwrap().direction.unwrap();
    let want = -crate::terrain::toward_sun(30.0, drawn);
    beam_is(
        Vec3::from_array(direction),
        want.to_array(),
        "30° up, from where it was drawn",
    );
}

/// A call that gives only the brightness leaves the sun's rotation, and its
/// record's transform, exactly as they were.
#[test]
fn a_brightness_alone_keeps_the_suns_rotation() {
    let (mut app, mut link) = lit_scene("lux-only");
    let rotation = |app: &App| {
        let e = entity_named(app, "main_light");
        let t = app.world().get::<Transform>(e).unwrap().rotation;
        [t.x.to_bits(), t.y.to_bits(), t.z.to_bits(), t.w.to_bits()]
    };
    let before = rotation(&app);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_intensity": 0.5})),
    );
    app.update();
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 5_000.0);
    assert_eq!(rotation(&app), before);
}

/// A call that names only a sun value keeps the ambient exactly: a
/// brightness of 127, which does not survive the sky's scale and back, is
/// still 127, bit for bit, in the same colour.
#[test]
fn a_call_naming_only_the_sun_keeps_the_ambient_exactly() {
    let (mut app, mut link) = lit_scene("keep-ambient");
    let held = ambient_as_held(&app);
    assert_eq!(held.0, 127.0f32.to_bits());
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    assert_eq!(ambient_as_held(&app), held);
}

/// The sun's own brightness is kept exactly when the call gives none: 8001
/// lux, which does not survive the sky's scale and back, is still 8001 after
/// an altitude alone; and a light set to 90 000 after a sky call keeps its
/// 90 000, not what the sky last asked for.
#[test]
fn the_suns_own_brightness_is_kept_exactly() {
    let (mut app, mut link) = sky_scene(&workspace("keep-lux"));
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 8001.0, "direction": [0.3, -0.7, 0.2]}),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    assert_eq!(the(&mut app, "main_light").0.to_bits(), 8001.0f32.to_bits());

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day"})),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 90000.0, "direction": [0.3, -0.7, 0.2]}),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 20.0})),
    );
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 90_000.0);
}

/// One angle given, the other is read from the beam the light is drawn
/// with, never from a sky asked for earlier: a light set with no direction
/// shines along the spawn's default (63.4° up), and an azimuth alone keeps
/// that altitude and the light's brightness.
#[test]
fn one_angle_given_reads_the_other_from_the_drawn_light() {
    let (mut app, mut link) = sky_scene(&workspace("drawn-angle"));
    send_ok(
        &mut link,
        &mut app,
        light(serde_json::json!({"name": "main_light", "intensity": 10000.0})),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_azimuth": 90.0})),
    );
    app.update();
    let (lux, beam) = the(&mut app, "main_light");
    assert_eq!(lux, 10_000.0);
    beam_is(beam, [-0.4472, -0.8944, 0.0], "63.4° up, from the east");
}

/// After `night` in one world, a world whose sun has no direction is
/// opened: an azimuth alone keeps that sun's own brightness and the
/// altitude it is drawn at, not night's.
#[test]
fn an_earlier_sky_does_not_reach_a_world_opened_after_it() {
    let dir = workspace("after-night");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "night"})),
    );
    app.update();
    let world = world_of(
        &dir,
        "undirected",
        serde_json::json!([
            {"id": 2, "name": "sun", "transform": {"position": [0.0, 30.0, 0.0]},
             "light": {"light_type": "directional", "intensity": 9000.0}}
        ]),
    );
    load(&mut link, &mut app, &world);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_azimuth": 90.0})),
    );
    app.update();
    let (lux, beam) = the(&mut app, "sun");
    assert_eq!(lux, 9_000.0);
    beam_is(beam, [-0.4472, -0.8944, 0.0], "63.4° up, from the east");
}

/// A sun shining straight down has no compass direction to read: an
/// altitude alone turns it to the fixed azimuth, due south.
#[test]
fn a_vertical_sun_turned_by_its_altitude_faces_south() {
    let (mut app, mut link) = sky_scene(&workspace("vertical"));
    send_ok(
        &mut link,
        &mut app,
        light(
            serde_json::json!({"name": "main_light", "intensity": 9000.0, "direction": [0.0, -1.0, 0.0]}),
        ),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    beam_is(
        the(&mut app, "main_light").1,
        [0.0, -0.5, -0.8660],
        "from the south",
    );
}

/// The horizon: an altitude given at or below it leaves no light; a sun
/// raised by its altitude alone keeps its own brightness, 0 after `night`,
/// and the answer marks it up; a brightness then lights it.
#[test]
fn the_horizon_applies_when_the_altitude_or_brightness_is_given() {
    let (mut app, mut link) = lit_scene("horizon");
    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": -5.0})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert_eq!(sun.lux_after, 0.0);
            assert!(!sun.above_horizon);
        }
        other => panic!("{other:?}"),
    }
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 0.0);

    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "night"})),
    );
    app.update();
    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert_eq!(sun.lux_after, 0.0);
            assert!(sun.above_horizon, "up, but unlit");
        }
        other => panic!("{other:?}"),
    }
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_intensity": 1.0})),
    );
    app.update();
    assert_eq!(the(&mut app, "main_light").0, 10_000.0);
}

/// A scene with no sun of its own is given one: a root directional light
/// named `sun`, which the answer reports and one undo removes. Lights on
/// shapes or under parents stay as they were beside it.
#[test]
fn a_sky_in_a_scene_with_no_sun_adds_one_named_sun() {
    let dir = workspace("addsun");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        GenCommand::DeleteEntity {
            name: "main_light".into(),
        },
    );
    app.update();
    assert!(directional(&mut app).is_empty());
    match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert!(sun.added);
            assert_eq!(sun.name, "sun");
            assert_eq!(sun.lux_after, 8_000.0);
        }
        other => panic!("{other:?}"),
    }
    app.update();
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("sun"));
    assert_eq!(lights[0].1, 8_000.0);
    beam_is(lights[0].2, [0.9962, -0.0872, 0.0], "sunset");
    let sun = entity_named(&app, "sun");
    assert!(app.world().get::<ChildOf>(sun).is_none(), "a root light");
    assert!(
        app.world()
            .get::<DirectionalLight>(sun)
            .unwrap()
            .shadow_maps_enabled,
        "the added sun casts shadows"
    );

    send_ok(&mut link, &mut app, GenCommand::Undo);
    app.update();
    assert!(directional(&mut app).is_empty(), "undo removes it");
    assert_eq!(ambient(&app).unwrap().0, 300.0);

    // Only a shaped, a parented and a mesh file's light: a root sun is
    // added beside them.
    open_no_root_sun(&mut link, &mut app, &dir);
    let (orb, torch, lamp) = (
        the(&mut app, "orb"),
        the(&mut app, "torch"),
        the(&mut app, "lamp"),
    );
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "day"})),
    );
    app.update();
    assert_eq!(the(&mut app, "sun").0, 10_000.0);
    assert_eq!(the(&mut app, "orb"), orb);
    assert_eq!(the(&mut app, "torch"), torch);
    assert_eq!(the(&mut app, "lamp"), lamp);
}

/// A sun added under the horizon gives no light, and the answer says it is
/// down; the added sun is marked changed, so `gen_undo_info` counts it
/// among what is not saved.
#[test]
fn a_sun_added_under_the_horizon_is_dark_and_marked_changed() {
    let (mut app, mut link) = sky_scene(&workspace("add-down"));
    send_ok(
        &mut link,
        &mut app,
        GenCommand::DeleteEntity {
            name: "main_light".into(),
        },
    );
    app.update();
    app.world_mut().resource_mut::<DirtyTracker>().clear();
    let id = match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": -10.0})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert!(sun.added);
            assert_eq!(sun.lux_after, 0.0);
            assert!(!sun.above_horizon, "the answer says it is down");
            sun.id
        }
        other => panic!("{other:?}"),
    };
    app.update();
    assert_eq!(the(&mut app, "sun").0, 0.0, "no light");
    let dirty = app.world().resource::<DirtyTracker>();
    assert!(dirty.is_dirty(&wt::EntityId(id)), "marked changed");
    match send_ok(&mut link, &mut app, GenCommand::UndoInfo) {
        GenResponse::UndoInfoResult { dirty_count, .. } => {
            assert_eq!(dirty_count, 1, "counted as not saved")
        }
        other => panic!("{other:?}"),
    }
}

/// The added light takes the next free name: with a cube named `sun` in
/// the scene, sunset adds `sun_2`, which the answer names with its id, and
/// the cube is left as it was.
#[test]
fn an_added_sun_takes_the_next_free_name() {
    let (mut app, mut link) = sky_scene(&workspace("sun-2"));
    send_ok(
        &mut link,
        &mut app,
        GenCommand::DeleteEntity {
            name: "main_light".into(),
        },
    );
    send_ok(&mut link, &mut app, cube("sun"));
    app.update();
    let cube_at = |app: &App| {
        let e = entity_named(app, "sun");
        (
            *app.world().get::<Transform>(e).unwrap(),
            app.world().get::<DirectionalLight>(e).is_some(),
        )
    };
    let before = cube_at(&app);
    let id = match send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "sunset"})),
    ) {
        GenResponse::SkySet { sun: Some(sun), .. } => {
            assert!(sun.added);
            assert_eq!(sun.name, "sun_2");
            sun.id
        }
        other => panic!("{other:?}"),
    };
    app.update();
    let lights = directional(&mut app);
    assert_eq!(lights.len(), 1, "{lights:?}");
    assert_eq!(lights[0].0.as_deref(), Some("sun_2"));
    let e = entity_named(&app, "sun_2");
    let registry = app.world().resource::<NameRegistry>();
    assert_eq!(
        registry.get_id(e),
        Some(wt::EntityId(id)),
        "the answer's id"
    );
    assert_eq!(cube_at(&app), before, "the cube untouched");
}

/// A sun added where the call names only some of its values takes day's
/// for the rest, never an earlier sky's: after `night` in one scene, an
/// altitude alone in a scene with no sun stands it at day's azimuth and
/// brightness.
#[test]
fn an_added_sun_takes_days_values_for_what_the_call_does_not_give() {
    let dir = workspace("addday");
    let (mut app, mut link) = sky_scene(&dir);
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"preset": "night"})),
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        GenCommand::DeleteEntity {
            name: "main_light".into(),
        },
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_altitude": 30.0})),
    );
    app.update();
    let (lux, beam) = the(&mut app, "sun");
    assert_eq!(lux, 10_000.0, "day's brightness");
    beam_is(
        beam,
        [0.0, -0.5, -0.8660],
        "altitude 30 at day's azimuth, south",
    );
}

/// A sky the handler cannot draw is refused there too, whoever sends it:
/// nothing changes and no undo entry is made.
#[test]
fn a_sky_that_cannot_be_drawn_changes_nothing() {
    let (mut app, mut link) = lit_scene("refused");
    let lights = lights_as_bits(&mut app);
    let (undos, held) = (undo_count(&app), ambient_as_held(&app));
    for call in [
        serde_json::json!({"preset": "sunset", "sun_intensity": -1.0}),
        serde_json::json!({"sun_altitude": 120.0}),
        serde_json::json!({"preset": "day", "ambient_color": "teal"}),
    ] {
        let resp = link.send(&mut app, sky(call.clone()));
        assert!(
            matches!(resp, GenResponse::Error { .. }),
            "{call}: {resp:?}"
        );
        app.update();
        assert_eq!(lights_as_bits(&mut app), lights, "{call}");
        assert_eq!(undo_count(&app), undos, "{call}");
        assert_eq!(ambient_as_held(&app), held, "{call}");
        assert_eq!(fogged_cameras(&mut app), 0, "{call}");
    }
}

/// A brightness of −0, which is not below 0 and so is taken, is kept as
/// plain 0, for the sun and for the ambient light alike.
#[test]
fn a_brightness_of_minus_zero_is_plain_zero() {
    let (mut app, mut link) = lit_scene("minus-zero");
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_intensity": -0.0, "ambient_intensity": -0.0})),
    );
    app.update();
    assert_eq!(
        the(&mut app, "main_light").0.to_bits(),
        0.0f32.to_bits(),
        "the sun"
    );
    assert_eq!(ambient_as_held(&app).0, 0.0f32.to_bits(), "the ambient");
}

/// A sun added at a brightness of −0 is added at plain 0, in the scene
/// and in its record.
#[test]
fn an_added_sun_at_minus_zero_is_plain_zero() {
    let (mut app, mut link) = sky_scene(&workspace("add-minus-zero"));
    send_ok(
        &mut link,
        &mut app,
        GenCommand::DeleteEntity {
            name: "main_light".into(),
        },
    );
    app.update();
    send_ok(
        &mut link,
        &mut app,
        sky(serde_json::json!({"sun_intensity": -0.0})),
    );
    app.update();
    assert_eq!(
        the(&mut app, "sun").0.to_bits(),
        0.0f32.to_bits(),
        "the scene"
    );
    let e = entity_named(&app, "sun");
    let record = app
        .world()
        .get::<crate::gen3d::extras::Authored>(e)
        .unwrap();
    let lux = record.entity.light.as_ref().unwrap().intensity;
    assert_eq!(lux.to_bits(), 0.0f32.to_bits(), "the record");
}

/// A clear and a world opened put the sky's fog back to the default, not
/// only off: after `sunset`, a bare `fog_enabled` draws the default
/// fog's colour and distances, not sunset's.
#[test]
fn a_clear_or_an_opened_world_puts_the_default_fog_back() {
    let dir = workspace("fog-default");
    let (mut app, mut link) = sky_scene(&dir);
    let saved = save(&mut link, &mut app, "plain");
    let want = crate::terrain::SkyFog {
        enabled: true,
        ..crate::terrain::SkyFog::default()
    };
    for (what, clearing) in [
        (
            "a clear",
            GenCommand::ClearScene {
                keep_camera: true,
                keep_lights: true,
            },
        ),
        (
            "an opened world",
            GenCommand::LoadWorld {
                path: saved.clone(),
                clear: true,
            },
        ),
    ] {
        send_ok(
            &mut link,
            &mut app,
            sky(serde_json::json!({"preset": "sunset"})),
        );
        app.update();
        send_ok(&mut link, &mut app, clearing);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(fogged_cameras(&mut app), 0, "{what}: drawn");
        send_ok(
            &mut link,
            &mut app,
            sky(serde_json::json!({"fog_enabled": true})),
        );
        app.update();
        let fog = app.world().resource::<crate::terrain::SkyFog>().clone();
        assert_eq!(fog, want, "{what}");
        assert_eq!(fogged_cameras(&mut app), 1, "{what}: drawn again");
    }
}
