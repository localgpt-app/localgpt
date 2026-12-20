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
