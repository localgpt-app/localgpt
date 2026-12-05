# Changelog

All notable changes to LocalGPT are documented in this file.

## [Unreleased]

### Added

- **Share, in the desktop app's bar.** It hosts Gen's collaborative session over the world in the window: a name, browsers on this network if wanted, a relay for people elsewhere; then the session's PIN, the link for a browser, the address another LocalGPT joins at and the relay's internet link, each copied with a click, the guests counted on the button, and **Stop sharing**, which ends the listener, the relay and every guest's connection. Guests watch, walk and talk; none of them edits, because on a package opened live an edit of theirs would change the world outside its one authority. The same panel joins someone's session — by address, or found on this network — in a window of its own, after asking its host, so a session that is gone or wants a PIN is said there; and it lists the sessions shared from this computer, each to replay or to export as one `.world` file.
- **MCP, in the desktop app's bar.** Gen's relay over the world in the window, on and off, for an agent whose MCP server is `localgpt gen mcp-server --connect`; the panel has the line and the configuration to copy. Not on a package opened live, which changes only through its API (`localgpt world mcp`), nor in a replay or a guest's window.
- **`localgpt-app --replay <session>` and `--join [host[:port]]`.** A session played back as a time-lapse (`--replay-speed`), and someone's session as a guest (`--pin`), each a window of its own, as the Share panel opens them. A guest's PIN goes to that window in its environment, never on its command line.
- **Actors and cameras move on keys.** An entity's `ext-cinematography.track` keys its local translation, rotation and scale in seconds, with the format's interpolation, easing, clip and extrapolation, and an actor and a camera are staged and keyed with the ordinary `SpawnEntity` and `ModifyEntity` ops — no new op. The authority reads every track a batch carries as the format does — on a spawned entity, in a patch, in an op inside a `Batch`, on a creation's part, in a placed copy's override — and refuses a bad key with the whole batch, naming the op and the field (`op 1: /ModifyEntity/patch/ext-cinematography/track/channels/translation/1/time_s`), also when a placed copy or a creation is written as an array, as the format reads it too. A key the block does not have (`trak`) is kept: the receipt warns of it in an entity's own block, and lint notes it (`carried-not-run`), on a creation's part once a copy is placed. The corpus has eleven batches about keys: nine mistakes it refuses, the misspelt key it keeps, and a track on an entity that also behaves, which commits. Behaviors run after the track, in array order, on the same clock, and one sampler in `world-agent::presentation` is the arithmetic for all of it: Gen poses a live package with it, the camera looks through a keyed shot that aims and focuses on a keyed actor where both are at that moment, and the thumbnails follow. Tracks play there, in `lint --time-s` and in `screenshot --time-s`; Gen with a world loaded from a folder, and the exported web viewer, show the authored transform and the behaviors. A live canvas does not draw a placed copy's parts (it never has), so a track on a part shows in the lint alone. What the canvas draws is the document on screen: a replayed entry during a replay, else a proposal waiting for the person, else the entry on screen with a held inspector preview in it. One track that does not read stops nothing else there: that entity is drawn from its authored transform and its behaviors, and the log names it once, while the lint and a timed screenshot refuse it. A behavior hidden on the timeline is not drawn; the document keeps it.
- **`localgpt world lint --time-s 2`.** The world at a moment, still with no app: each entity's track, then its behaviors. With `--json` the report adds `time_s`, every entity's local position, rotation and scale and its origin through its parents (`poses`, by id), and each shot's resolved `position`, `forward`, `up` and `focus_distance_m`; in text it opens with the second (`at 2 s`). A time that is not finite and nonnegative is refused, and so is a track that does not read, naming the entity and the field. `world_lint` takes `time_s` too.
- **`localgpt world screenshot --time-s 2 --camera dolly`.** One moment through one camera, the same picture every time: the scene is posed at that moment for the few frames an offscreen camera takes to draw it, and nothing is committed, the playhead, the selected shot and the person's camera stay where they were. What the song's modulations drive stays at the playhead. A camera alone is the playhead's moment, a time alone the person's view. A picture, plain or timed, shows the canvas as it is drawn, a proposal waiting for the person or a replay included, while `revision` and `tip` name the committed entry. A camera is named as `find --camera` names one: its name, or its id as `#5` (quote it in a shell: `'#5'`); a bare number that is no entity's name is read as an id, which `find --camera` now does too, and its answer names the shot and its id. The reply waits until the PNG is written and says `time_s` and `camera`, and `--json` prints it as the app wrote it; a bad time, an entity that is not a camera and a track that does not read are refused, with 400, 404 and 422 from the API. An app that does not take a time or a camera draws the person's view now and says neither: the command then fails, saying the app took its own view. `world_screenshot` takes `time_s` and `camera`, and `world_find` refuses a `camera` sent as a number where it used to drop it.
- **`localgpt gen mcp-server --connect` and `localgpt gen --export-session` run in `localgpt` itself.** The bridge to a window's relay and the session's zip need no window, so the command line runs them with neither the desktop app nor `localgpt-gen` installed: `npx -y localgpt gen mcp-server --connect` is a whole MCP server entry for the window you are looking at. Everything else `localgpt gen` takes still goes to Gen as typed.
- **`gen_save_world` warns about what it does not keep.** A teleporter, drawn by a mesh that is neither a parametric shape nor a mesh asset, and a sign, a force field and a gravity zone, whose parts the format does not carry, were saved without what draws them and loaded as nothing, with no word of it. The save's answer now has a warning for each, naming it and what it will load without, found by its components, not its name; a node of a glTF scene saved by its source comes back with the scene and is not warned about, unless a material edit wrote the scene a new file, which is named by its digest as Gen's own mesh files are, so the save warns about the nodes though they come back with it. An NPC, a glTF loaded with `gen_load_gltf`, the player and a spawn point, which the save leaves out altogether, are warned about as not in the saved world. The answer lists them under "Warnings:", where it said "Validation warnings:". The saved file is unchanged.

### Changed

- **Timestamps run on jiff, and chrono is gone.** chrono 0.4 is unmaintained (RUSTSEC-2026-0543), and every use of it in the workspace was a UTC instant in `localgpt-gen`: the `.sync.ron` manifest's timestamp strings, panorama world names and the gallery's creation times. jiff 1.0 with default features off and only `std` (and the `alloc` it implies) covers all three, and no time zone database or wasm bindings ride along with it. No shape a person or a file sees moves: `.sync.ron` keeps chrono's `to_rfc3339` byte shape — an explicit `+00:00` offset and AutoSi fractional seconds of 0, 3, 6 or 9 digits, not jiff's `Z` with as few digits as it can — panorama names stay `panorama_YYYYMMDD_HHMMSS` in UTC, and gallery dates stay `%Y-%m-%d` in UTC, each held by fixed-time tests. The one public break, on `localgpt-gen`'s 0.x surface: `WorldGalleryEntry::created_at` is now `Option<jiff::Timestamp>` where it was `Option<chrono::DateTime<Utc>>`. A file's metadata time beyond what jiff represents (years -9999..=9999) is refused to `None` with a warning naming the file: an unknown date in the gallery, sorted last, never a clamp.
- **A session hosted under a name already used gets a folder of its own** (`<name>-2`, …), in Gen and in the app. A second session under one name wrote its revisions after the first's in the same log, and neither folded; resuming a session under its own name still continues it.
- **`localgpt gen --version` says `localgpt gen`,** not `localgpt-gen`.
- **What Gen's placing tools generate is a mesh file, and comes back whole.** A terrain with heights, a path, a foliage patch, a raw mesh (`gen_spawn_mesh`), and `gen_apply_blockout`'s terrain with heights and paths and `gen_populate_region`'s trees were meshes on their entities that no record held, so an undo, a redo or a save and load brought them back as nothing, and a foliage patch's instances were lost by any of them. Each is now written when placed as a mesh file in the workspace's `cache/assets/`, named by the SHA-256 of its bytes, and its entity's record names that file as its mesh asset, with no material or shape: the entity is drawn at once from the mesh in memory, under a child named `mesh`, and every respawn draws the file. A foliage patch is one file whose instances are nodes under its `mesh` node; the trees a region is populated with share one file; placing the same thing twice writes the file once. The entities are of type mesh, where the terrain, path and blockout pieces were primitives and the patch a group. A file that cannot be written places nothing and the tool answers why (the blockout and populate tools stop there and say how many entities they placed before). `gen_spawn_mesh` answers with what of its material the file keeps as something else: alpha `add` or `multiply` as blend, a reflectance above 0.5 as 0.5, a colour, metallic, roughness or reflectance outside 0 to 1 at the nearest end. A terrain's resolution, its cells per side, is placed between 1 and 512 (at most 513 vertices a side, a file of about 15 MB): `gen_add_terrain` places a larger one at 512 and 0 at 1, and its answer says so; the blockout's terrain is always 128. Water and a flat terrain with a side over 400 m, wider than the format lets a shape be, are mesh files too, where their planes made a saved world fail validation, and so is a region box or hero slot `gen_apply_blockout` places, or a region box `gen_modify_blockout` adds or resizes, with a side over 400 m, which stays a marker with no collider until a respawn, as the boxes do, though a world entity put under it keeps its own; a box resized across 400 m is placed again under its id and name, with its role, tier and parent and with what is named under it still under it, and a resize whose box cannot be stored leaves the region as it was, its bounds and its box, and says what outside the new bounds it removed; `gen_add_terrain`, `gen_add_water`, `gen_apply_blockout` and `gen_modify_blockout` say so in their answers. Water's opacity is kept within 0 to 1, as a plane and as a mesh file, and `gen_add_water` says when it was not. The save no longer warns about a foliage patch that names its file. After a load, an undo or a redo, a terrain, a path and a foliage patch draw from their files but come back without what was made beside the mesh: `gen_query_terrain_height` does not see such a terrain, nor path following such a path. A screenshot's highlight, the inspector's selection glow and its material section reach the nodes that draw such an entity, the glow through a copy of their material, which the trees of a region share.
- **Gen's workspace store of mesh files is swept at startup.** A file in `<workspace>/cache/assets/` that nothing has used for 30 days (placed, placed again, drawn by a load or a respawn, or copied into a world by a save within them) is removed when Gen starts; nothing is removed while it runs, and nothing from a world's own `assets/`. A placement not saved within 30 days then loads without its mesh.
- **`gen_modify_entity` edits what a mesh file draws.** On an entity drawn by a mesh file it wrote a material onto the entity itself, which drew nothing and which the next respawn dropped. A colour alone is now an override on the file's top-level nodes (`mesh_asset.node_overrides`), with no file written; any other material field (metallic, roughness, emissive, alpha mode, unlit, double-sided, reflectance) writes one new file in which only those keys of its material are changed, its textures, name, extras and other extensions kept, and whose geometry is the old file's byte for byte; the entity names it and loads it, and the old file stays for undo. The answer names what the new file keeps otherwise of the fields the edit sets: alpha `add` or `multiply` as blend, a reflectance above 0.5 as 0.5, a value outside 0 to 1 at the nearest end, a colour in the sRGB it was given. A colour given with them goes into the new file and the colour overrides are dropped. On a file with more than one material (an imported model), one that reads an image or a buffer from beside itself, or a text `.gltf` (only a binary glTF can be rewritten), only the colour can change, and another field is refused with nothing changed, saying why; a colour on a file whose top-level nodes have no names is refused too, and any edit of a file that is neither a binary glTF nor JSON is refused as not readable. A new file a material edit of an import writes is named by its digest, as the files Gen generates are. `gen_modify_batch` refuses the whole batch for any of these, and only a new file that cannot be written fails its item alone. `gen_entity_info` and `gen_scene_info` report an override's colour as the entity's colour, and `gen_bulk_modify`'s recolour reaches such an entity as the same override; the recolour of every entity it changes, a primitive's material as much as a mesh file's override, is one history entry, which `gen_undo` takes back whole, an NPC coming back as an NPC, and the answer names each entity whose edit was refused, with the reason. A session's or the live canvas's patch that keeps the file and only adds to its overrides (each node keeps an override setting at least what it set) recolours what is drawn with no reload, and one that takes an override or a field of one away reloads the file, whose own colours and visibility come back; a second patch of an entity in the same frame reads the file the first gave it, and so does a second material edit of it in that frame, by `gen_modify_entity` or a recolour, whose record keeps the first's new file. A file edit takes away an override still waiting for the old file's nodes, and a label hung on the entity stays. A file whose load finishes after a later edit's is not drawn over it. An undo or redo that respawns an entity, of a recolour or of any `gen_modify_entity` edit, puts back its role, its placement tier and the blockout region it was placed for, which its record does not hold, so a recolour by the role finds it again, also when two undos or redos respawn it in one frame or a role or tier was set earlier in that frame; a label hung on it is still lost.
- **`gen_save_world` carries a world's mesh files into its `assets/`.** Every mesh file named by its digest that the world's entities, its creations' parts or any edit of its history names (op and undo, redo tail included) is copied into the world's `assets/` under the same name, unless a copy with those bytes is already there, and the reference stays the bare name with its digest; such a file is no longer copied into `assets/meshes/` under a path the format forbids. A loaded world, its undo and its redo draw from those copies with the workspace's store gone. A file the save finds in no folder the session knows is named in a warning, and its reference keeps the digest its name gives. A redo tail an edit has cut is not carried. Imported models still go to `assets/meshes/<name>`.
- **Gen can write a mesh and its material as a mesh file named by its content** (`gen3d::mesh_file`): a binary glTF of one node named `mesh`, one triangle-list primitive and one material, with no other name, no generator parameters and no extras, that encodes the same mesh to the same bytes, stored once under the lowercase SHA-256 of its bytes. Its base colour is linear, as glTF holds it, and the material read back is the one Bevy's glTF loader makes of it; additive and multiplicative alpha are kept as blend, a reflectance above 0.5 as 0.5, and a colour, metallic, roughness or reflectance outside 0 to 1 at the nearest end, and the writer says so. A patch with no instances is a `mesh` node with no children. `gen_export_gltf` frames its file with the same code, and a scene with no mesh no longer gets an empty binary chunk.
- **Gen's behaviors run through the shared evaluator.** The arithmetic moved from Gen's `f32` tick to `world-agent::presentation`'s `f64` one, which the lint uses too; a component no behavior touches stays the authored value bit for bit.
- **On a live canvas, an orbit's `center` and a look-at's `target` are that entity where it stands at the same second,** its own track and behaviors run first, so a moon follows a planet that itself orbits. Positions are found first: an orbit's `center` is read for a position, and so is the `target` of a look-at followed in its list by a spin, a swing or a pulse with a pivot (the list as written decides, never the moment). Entities joined round a ring of such readings read each other where their tracks put them. Every other look-at only turns its entity and is turned afterwards: it faces where its target ends up, whatever ring the two are in, and one that looks at its own entity faces where its list ends up taking it. It is a function of the document and the second alone, never of the order the entities come in, so the canvas, the lint and a screenshot at a time agree. A `center` or `target` is read in that entity's own parent's frame and the reader's pose is written in its parent's, so the two meet only under one parent; a camera aims across parents with its `aim_entity`. Gen with a saved world, outside a live canvas, still reads a `center` or `target` where that entity was drawn the frame before.
- **On a live canvas with a running time, behaviors follow the playhead.** A song, a shot list, a tour or keyed tracks (the latest end of their clips, or last key) give a world a running time on the desktop timeline, and while it has one its tracks and behaviors are drawn at the playhead's second: they hold while it is paused and move with a seek, and a world with no song opens paused at its start, where its behaviors used to run regardless. Under a song the picture moves every frame and is pulled onto the song as the audio reports where it is, snapping to it when it is more than a tenth of a second off; between reports it runs no more than a few hundredths of a second past the last and never back, so a song that goes quiet is waited for. A song keeps the time only while the audio engine reports where it is. A world of behaviors alone, or one whose timeline loses its length, runs on a clock of its own.
- **The vendored authoring suite is the format's 0.5.3 one,** thirty-one more cases about tracks, and the live authority passes all forty.
- **openworldformat 0.5.3,** for tracks.

### Fixed

- **A screenshot waits for the mesh files still loading.** `gen_screenshot` and `gen_export_screenshot` took the picture after a fixed few frames, so an entity respawned by an undo or a load, whose file arrives a few frames later, could be missing from it; they now also wait while a file is on its way, for at most 120 frames more, and not for a file that failed to load.
- **`gen_export_html` finds the world's mesh files Gen wrote.** The page, written to the world's `export/index.html`, looked for mesh files and the soundtrack under `assets/` beside itself; it now reads them from `../assets/`, the world's own folder, where a generated mesh file (named by its digest) and the soundtrack are. An imported model, recorded as `assets/meshes/<name>`, is still not found by the page. A browser opening the page from disk may still refuse to fetch them.
- **A `once` path ends on its last waypoint.** Rounding in the path's single-precision length could leave the walk a hair past its last leg, and the entity then sat on its first waypoint from the end of the path on (a path of three or more waypoints; two never); a `loop` or `ping_pong` path could show the same for a frame at its wrap or turn. Past its last leg an entity is at the last waypoint, facing along the last leg that has a length.
- **Moving an animated entity in Gen moves what its behaviors start from.** `gen_modify_entity` set the behaviors' authored transform from the pose the last frame left, so the next frame put the entity back; it takes the edited values now. A live patch that replaced an animated entity's behaviors, and moved nothing, started them from that pose too; it keeps the authored transform.
- **An id reference means the document's entity.** A loaded world whose entity has id 2 or 3 shares the id with the camera or the default lights Gen keeps through a load, and an orbit or look-at bound to that id could follow the camera; an id now resolves to the entity the scene registered under it, which is the document's, and to the one that carries it when the registered one is not in the scene (an id whose new entity is not spawned yet, say).
- **The words about stored assets and `verify` say what the code does.** A world stores by hash an entity's mesh, its material's textures and the soundtrack; an entity's own sound file is used by the path it was given, neither copied nor renamed. `verify` checks the meshes and textures of the world's placed entities against their hashes, not a creation's parts, the soundtrack or an entity's sound: the `ok` lines of `localgpt world verify` (with an open app and without), its help, the `world_verify` tool's description and the canvas's route list said every asset, and now say that. For 0.6.0's gallery packages, then, `verify` holds for their meshes and textures, and their music is stored by hash but not checked. The behaviors page's look-at example targets `sun`, the entity its orbit example circles, where it targeted a `camera` nothing is named, and the page says what orbit `tilt` does: an ellipse in the orbit's plane, not an inclined orbit.
- **Moving a wandering NPC moves the centre it wanders about.** `gen_modify_entity` set the centre from the pose the NPC's walk had reached, not the position the edit gave it; it takes the edited position now, and an edit that leaves the position alone keeps the centre.
- **Moving an animated entity under another parent keeps what its behaviors start from where it was.** A `gen_modify_entity` that changed only the parent kept the entity where it was in the world but left what its behaviors start from in the old parent's frame, so the next frame moved it with the new parent's offset; that authored transform now moves into the new parent's frame too, keeping its place in the world (an orbit's centre and a path's waypoints stay as they were). `gen_modify_entity` now refuses to make an entity its own parent, as `gen_modify_batch` does.
- **Removing an entity no longer takes another's id with it.** When a loaded world gave an id still held by an entity Gen kept (the camera or a default light), removing that kept entity also dropped the id from the entity that now held it, so deleting or editing it by id, and the inspector, no longer found it; the id stays with its live holder.
- **Removing an entity no longer takes another's name with it.** An entity given a name another entity held took the name, but the earlier holder kept its way back to it, and removing that holder then dropped the name from the live one, so nothing could find it by name; the name stays with its live holder, as the id does.
- **`gen_modify_batch` edits as `gen_modify_entity` does.** The batch tool changed the scene but not what an animated entity's behaviors start from, a wandering NPC's centre, a patrol's points or, on a new parent, the behaviors' frame, so the next frame could undo its move; each item now goes through the one edit the single tool makes.
- **A move and a new parent in one edit both apply.** An edit that set a position, rotation or scale and a parent together reparented in place after the move, recomputing the transform from where the entity had been, so the move was lost. The edit's position, rotation and scale are now in the new parent's frame, as a spawn's and the saved world's are, and what it leaves alone keeps its place in the world, a second edit of the entity in the same frame starting from what the first left.
- **A saved or redone world keeps a reparent.** The record Gen saves and undoes from kept an edited entity's old parent, and its transform in the old parent's frame, so a saved animated entity, or a redone reparent, came back under the old parent or at the old offset under the new one. The record now takes the new parent and the transform in its frame.
- **Moving a patrolling NPC shifts its patrol by the move.** `gen_modify_entity` shifted the patrol's points by the distance from where the NPC's walk had reached, not from where it was placed, so the patrol landed off by however far it had walked; the shift is now measured from where it was placed. `gen_add_npc` now records that place, so an undo or redo of an edit to a walking NPC also puts it back there, and a behavior, sound or trigger added to it records it rather than the pose its walk had reached.
- **Moving an NPC under another parent keeps its wander and patrol where they were.** A reparent moved the NPC's behaviors' base into the new parent's frame but left its wander centre and patrol points in the old one, so it walked off by the new parent's offset; they now go through the same change of frame, keeping their place in the world.
- **An entity can no longer go under one of its own descendants.** `gen_modify_entity` and `gen_modify_batch` accepted a parent that sat inside the entity, and the hierarchy then looped; the edit is now refused with an error naming both entities, and nothing of it applies. A parent an earlier item of the batch, or an earlier edit in the same frame, gave counts; a batch with such an item is refused whole, as it is for a missing entity, with every item's reason listed (an item making an entity its own parent no longer hides a later item's cycle).
- **A parent that does not exist is an error.** `gen_modify_entity` given a parent name nothing had answered Modified, applied the rest of the edit and reparented nothing; it now refuses the edit with an error naming the parent, and nothing of it applies, as `gen_modify_batch` already refused such a batch. An edit of an entity that does not exist says that first.
- **A spawn under a parent that does not exist is an error.** `gen_spawn_primitive` and `gen_spawn_mesh` given a parent name nothing had placed the entity at the root and answered Spawned; they now refuse it with an error naming the parent, and spawn and record nothing, as `gen_spawn_batch` refuses such a batch.
- **Undo and redo keep an edited entity's children.** An undo or redo deletes the edited entity and respawns it from its record, and the despawn took its children with it, while the name registry still named them. The named children of an entity an undo or redo respawns are now taken off it first and put back under the respawned entity, alive, registered and where they were in the world; an NPC child stays an NPC. The children are those under it as of the frame, so a second undo or redo in the same frame, or one after a reparent in it, keeps them too. An undone or redone batch now runs every delete before any spawn and spawns its entities together, so a `gen_modify_batch` that lists a child before its parent no longer leaves the child despawned but still named (a later edit of it panicked the app). A child the entry itself deletes still goes.
- **A parent spawned in the same frame is where its spawn put it.** An edit that moved an entity under a parent spawned earlier in the same frame read that parent as sitting at the origin, unturned and unscaled, since its global transform is not propagated until the frame ends, so the entity landed off by the parent's own transform. The change of frame now takes each parent's place in the world from its transform as spawned or last edited this frame, composed up its parents. These tools leave the transform and parent they spawn with for a later edit in the frame to start from: `gen_spawn_primitive`, `gen_spawn_batch`, `gen_spawn_mesh`, `gen_set_light`, `gen_add_npc`, `gen_spawn_player`, `gen_set_spawn_point`, `gen_add_teleporter`, `gen_add_terrain`, `gen_add_water`, `gen_add_path`, `gen_add_foliage`, `gen_add_sign`, `gen_add_force`, `gen_set_gravity` (a zone), `gen_audio_emitter` (one standing alone), `gen_apply_blockout`, `gen_populate_region`, `gen_modify_blockout`, `gen_spawn_instance` and `gen_define_creation` (an instance put in place of the originals), `gen_load_world` and `gen_load_region`, and undo and redo for what they bring back. A glTF scene from `gen_load_gltf`, which arrives only once its asset has loaded, a HUD element and a joint, which have no place in the world, and the entities named in a loaded glTF scene are not recorded.
- **Undo and redo bring an NPC back as an NPC.** The history restores an entity it deletes and respawns from its record, which holds no NPC, so undoing or redoing an edit of an NPC `gen_add_npc` made, a behavior added to or removed from it, or its deletion (alone, in a batch, or as an original a creation replaced) brought back a plain, bodiless entity that no longer walked or talked. The history now keeps, beside each such entry, what made it an NPC (its marker, its walk before and after the entry and its dialogue tree), and an undo or redo makes the entity an NPC again, with its body and nameplate, walking from its start at the place its record gives. A dialogue is not part of the history: an NPC an undo or redo respawns keeps the dialogue it has at that moment, one `gen_set_npc_dialogue` set earlier in the same frame included and one an earlier undo or redo in the frame brought back, and the kept tree is used only for one no live entity holds, a deleted NPC brought back or an original a creation replaced. A history loaded with a world has none of this, so undoing an entry made before the load still brings back a plain entity; clearing the scene resets the history, so it is not undone at all.
- **A redone spawn comes back where it was spawned, with its shape.** The redo record of a spawn was taken from the scene before the spawn's commands had applied, so it held a name and nothing else: a box spawned at (5, 0, 0), undone and redone, came back at the origin with no mesh. Every tool's redo record of an entity spawned in the frame is now built from what the spawn itself set: the whole record for `gen_spawn_primitive`, `gen_spawn_batch`, `gen_set_light` and the entities `gen_spawn_instance`, `gen_load_world` and the other world loads place; the place and parent for the other placing tools (`gen_spawn_mesh`, `gen_add_teleporter` and the rest), whose shapes the record has no field for. `gen_spawn_instance` no longer records a second, empty entry after its own, and `gen_spawn_batch` no longer records its undo and redo the wrong way round (undo re-spawned the batch and redo deleted it).
- **An edit in the frame of the spawn is kept by undo.** An edit of an entity spawned earlier in the same frame snapshotted the entity before the spawn had applied, so undoing the edit brought back a shapeless entity. The edit now starts from what the spawn set, so its undo brings the entity back with its shape where it was spawned, and the record a save writes holds the edit. An NPC spawned and edited in one frame takes the edit to its walk too (a moved patrol shifts with it), and undoes to the NPC; so does an NPC edited in the frame an undo or redo brought it back.
- **A redone behavior on an entity that had none is back.** `gen_add_behavior` on an entity with no behaviors inserts the component as a deferred command, and the redo record was taken before it applied, so undo then redo left the entity with none. The behaviors `gen_add_behavior` and `gen_remove_behavior` leave are now what the frame's later records read.
- **What an edit writes in the record reaches the save in the frame of a spawn or a move.** `gen_add_behavior` and `gen_remove_behavior`, and the other tools that write an entity's record, started from the record as the frame began, so a behavior added in the frame of the spawn wrote a record at the origin with no shape, and `gen_save_world` saved the entity there; a move in the same frame was lost the same way. The record now starts from what an earlier edit or the spawn set in the frame, and a later edit in the frame starts from what it wrote.
- **Deleting a parent in the frame its child was spawned deletes and restores the child.** `gen_delete_entity` found what lay under the entity by the parents as the frame began, so a child spawned or moved under it in the same frame was despawned but left named, and undoing the delete did not bring it back. It now counts the frame's parents.
- **Redoing `gen_add_npc` brings back the NPC.** Undoing and redoing the spawn of an NPC brought back a plain entity at the origin, since the entry held no NPC: it now brings back the marker, the walk from its start, the body and the nameplate, where it was placed. It comes back with the dialogue it had when the spawn was undone.
- **Two behaviors added in one frame are both kept.** `gen_add_behavior` on an entity with no behaviors inserts the component as a deferred command, so a second call in the same frame did not see the first and replaced it: each call now inserts the behaviors the frame's earlier calls added along with its own. The record holds them all, and each call's history entry holds the behaviors up to that call. The commands next to it read the same frame: an add after an undo or redo brought the entity back in the frame keeps the behaviors it came back with, where it dropped them; `gen_remove_behavior` in the frame of the first add removes it, where it answered that there was nothing to remove; a behavior added in the frame of a spawn or a move starts from the new place, where it moved the entity around the origin or its old place, and so do the bob and spin of `gen_add_collectible`; and a move in the frame of an add carries that add's base along.
- **Undoing a light that replaced one of the same name brings the old light back.** `gen_set_light` over an existing light gives the new light an id of its own, but its entry deleted the old id on undo and the new one on redo, so an undo did nothing (the old id was gone and the new light still held the name) and a redo only respawned the new light: an undo now deletes the new light and respawns the old one, and a redo the other way round. The old light's record is taken as the frame has it, so a light set twice in one frame undoes to the first. The old light's named children, which went with its despawn while their names stayed registered (an edit of one then crashed), move under the new light and follow the light the undo or redo brings back. A name held by something that is not a light (an NPC, a group) is refused, naming it, and nothing changes; before, that entity and everything under it were replaced, and an undo did not bring it back: the light stayed under the name.
- **A dialogue set on an NPC after its spawn survives the spawn's undo and redo.** An undo that deletes an NPC (its `gen_add_npc` undone) now hands the entry's redo the dialogue the NPC has at that moment, and a redo that deletes one (its `gen_delete_entity` redone) hands the undo the same, so the NPC comes back saying what it said when it went. A dialogue is still not a history entry of its own.
- **A bridge whose input ends still hands on the answers.** `mcp-server --connect` stopped the moment its stdin closed, dropping the window's answers to what had just been asked; it now tells the window it is done and passes on what comes back until the window hangs up.
- **A finished session says how far it got.** Its `session.json` named the head only at a snapshot, every 500 revisions, so a short session read as empty; the room records it when the session ends.
- **The relay's port file is removed only by the window that wrote it,** so closing one window no longer sends a client away from another's relay.
- **A camera straight above or below what it aims at is no longer an empty frame to lint** (`empty-frame`). It had no level right, so nothing measured in its frame; it now has the frame the app draws (looking down, −X up; looking up, +X up; standing on its aim, looking down −Z), so what it sees is measured and a timed report gives its `forward` and `up` as numbers.
- **A refused edit leaves a proposal, or a replayed frame, as it is drawn.** While an agent's proposal waits or a replay runs, a person's edit is refused, and the refusal put the entity back where the committed entry stands it: an entity the proposal moves jumped to its committed place until the proposal was decided, and one the proposal itself spawns stayed where the hand dropped it. Both now go back where the proposal, or the replayed frame, shows them.
- **Two of a placed kind have names of their own.** `gen_add_terrain`, `gen_add_water`, `gen_add_path`, `gen_add_foliage`, `gen_add_force`, `gen_set_gravity`'s zone, an unlabelled `gen_add_teleporter`, an unnamed `gen_set_spawn_point`, `gen_add_hud` without an `id` and `gen_add_joint` named what they placed `Terrain`, `Water`, `Path`, `Foliage`, `ForceField`, `GravityZone`, `Teleporter`, `SpawnPoint`, `HUD_<type>` and `Joint_<a>_<b>`, and `gen_add_sign` named a sign `Sign_` with its text's first ten characters. A second of a kind took the first's name (a sign, when its text began with the same ten characters): the first stayed in the scene but could not be reached by name, `gen_save_world` did not save it, and only one of the two came back by a redo. Each is now named by its kind and its id (`Path_14`, `HUD_Score_9`, `Joint_door_frame_12`), as the blockout tools name theirs, and an id whose name another entity already holds is passed over, so a name a caller chose in the same form is never taken; the blockout tools pass such a name over too. The answer says the name. A name a caller gives is kept: a teleporter's `label` another entity holds is refused, naming it, as `gen_spawn_primitive` refuses a taken name. `gen_add_foliage` answers with the patch's name and, beside it, how many instances it scattered, where its name used to carry the count. With several terrains now named apart, `gen_query_terrain_height` samples, for each point, the latest terrain whose area holds it, else the latest, where it took whichever terrain the registry met first.
- **`gen_add_foliage` is undone by the undo after it.** It made no history entry, so a `gen_undo` straight after it undid the edit before it; its undo now removes the patch and its instances. Its redo brings the patch back with its instances.
- **Terrain and foliage placed away from the origin are where they were asked to be.** `gen_add_terrain` and `gen_apply_blockout`'s terrain put the position into every vertex and into the entity's transform too, so a terrain asked for at (10, 2, −5) stood at (20, 4, −10); `gen_add_foliage` put each instance at its point under a group standing at the area's centre, so the patch stood twice as far out. The vertices are now local to the transform and each instance is at its point less the centre. An unseeded terrain drew one random seed for its mesh and another for the `Terrain` that records it (the blockout's recorded 0), so the recorded seed did not reproduce the heights; the seed is now drawn once and used for both.
- **Water, flat terrain and the blockout's boxes are the format's shapes, and come back whole.** `gen_add_water` built a mesh with the position baked in twice and a system moved it up and down, so an undo, a redo or a load brought back an empty entity, a save held a wave's momentary height and a vertical move was pulled back. Water is now a `Plane` at its `height` (the `position`'s y is not used, as the parameter always said) with a blend material and its waves as two `bob` behaviors of the same formula, so every respawn, the save, a session and other renderers keep them, and a move holds. A flat terrain (`gen_add_terrain` or the blockout's, `noise_type` flat) is a `Plane` in its colour, still a `Terrain`. `gen_apply_blockout`'s region volumes and hero slots and `gen_modify_blockout`'s added region are `Cuboid`s with their translucent, unlit material; resizing a region resizes its box's shape too. They are markers a player walks through, and have no collider, where their mesh had walls; a respawn (an undo or a redo of an edit to one, a load, or a session's op) brings them back as plain boxes, which do collide, since the record has nothing that marks them; an undo or redo puts back the blockout region a box was placed for, and the box still collides. None of these is warned about by `gen_save_world` any more.
- **A world entity drawn by a mesh file keeps it before the file has loaded.** Its source was set only once the asset server had the file, so a move, an undo record or a save taken in the frames before dropped its `mesh_asset`, and the web projection, which reads no records, dropped the reference's digest and node overrides always. The entity now carries its source, digest and overrides from its spawn. A hash-named reference (`<sha256>.glb`) that is not in the folder a respawn passes is looked for in the workspace's `cache/assets/` and in the `assets/` of every world loaded or saved this session, the latest first, so an undo, a redo or a session's op of such an entity, which pass no world folder, draws it; a copy whose bytes are not what its name promises is passed over for one that is, wherever it was looked for first. A readable name is looked for where it was before. A file's digest is read once while its length and time stay the same, right or wrong, not at every respawn.
- **Gen's glTF exports hold what a mesh file or an imported scene draws, in linear colour.** `gen_export_gltf`, `gen_export_world` and the inspector's snapshot wrote only meshes on registered entities, so an entity drawn by a scene's nodes below it — a mesh file's, an imported model's — was exported as an empty node; the meshes on the unregistered nodes below a registered entity are now its children in the file, each at its offset from it. The base colour was written as sRGB, where glTF holds it linear, so a re-imported export came back lighter; it is written linear now. A label hung on an entity is no part of what draws it, and is left out.

## [0.7.0] - 2026-11-15

### Added

- **`localgpt world lint`: what each camera sees, in numbers, and what is probably a mistake.** A line per camera says what is in its frame and the share of the frame each thing covers; then a line per finding, with a stable code and what would change it: a camera inside a wall (`camera-inside`), a frame with nothing in it, a subject behind something (`subject-hidden`), a focus outside the frame, an aim at an entity that is gone, a shot and its reverse on opposite sides of the line (`line-crossed`), a shot with no length, the same shape twice in one place, a world a thousand times too small, a figure sunk into the floor (`sunk`: a position is a shape's centre), and content this app keeps and never runs (`carried-not-run`). It is arithmetic over the document — the shapes' boxes, the transforms, the cinematography extension's own projection — so it needs no window, no renderer and no app; `--strict` exits 1 on a warning, `--json` has every number, and the shim serves it as `world_lint`. The codes are one list (`world-agent::lint::RULES`), never renamed, and tests hold the package guide and the user docs to it.
- **`localgpt world find`: which entities a phrase means.** "The red chair on the left", "both actors", "every wall except the back one": names, shape and colour words, sides and distance, height and size, counts, ordinals, lists and exceptions, resolved by rule with no model. Left and right are the person's while the app has the world open (its `/selection` now says where they stand and look), a shot's with `--camera`, else the world's opening view. A phrase that could mean several is a question, and one it only half understands picks nothing and says which word; both exit 1, because a guess would be an edit to the wrong thing. `world_find` is the shim's tool.
- **`localgpt world link`: a world in a link.** The whole manifest rides in the link's fragment — compact JSON, raw DEFLATE, base64url — and a browser never sends a fragment to a server, so opening `https://localgpt.world/world.html#world=z:…` uploads nothing and stores nothing. A drafted previs scene is about 1,600 characters. A world that needs files is refused, naming them. The viewer page opens such a link, offers the world as a JSON download, and draws it with no asset base, so it loads no file; the site's render check covers it. `world_link` is the shim's tool.
- **A tool can answer with a picture.** `gen_screenshot` and the shim's `world_screenshot` take `inline`, and then return the picture itself as MCP `image` content beside its path: a path is only an answer to an agent that shares the server's files, which one outside Gen's container does not. A picture over 3 MiB stays a path and the text says so. Every transport, the relay too, answers through one function (`mcp::tool_result`).
- **A refused batch is kept.** The authority appends every batch it refuses to the world's `.live/rejected.jsonl`, as it was sent, with who sent it, the entry it was read against and the reasons: the log shows what authors got right, and this is the half it never showed.
- **A corpus of what authors get wrong** (`crates/world-agent/tests/corpus/`): batches as they are sent — a typo, a field in the wrong place, another format's spelling of a shape, a name nothing has — each with the answer the authority must give, down to the words of a refusal an author acts on, replayed through `LiveWorld::submit` as a test. The same test sends every example in the package guide as written.
- **`docs/rfcs/authoring/three-live-lessons.md`**: the reading of a Three.js compiler for agents that the above came from, with what was taken, what was not, and what is open.
- **`localgpt` on npm.** `npm install -g localgpt`, or `npx -y localgpt world mcp` in an agent's MCP configuration, with no Rust toolchain: one package holding the command line prebuilt for macOS (Apple silicon and Intel), Linux (x64 and arm64, glibc 2.34 or newer) and Windows (x64), and a launcher that starts the one for the computer it is on with the same arguments, streams and exit status. It needs Node 18 or newer, and is built without the audio models. `.github/workflows/npm.yml` builds the five, installs the tarball on each platform and runs what it installed before it publishes; run by hand it is a rehearsal that publishes nothing (`cargo xtask npm-package` writes the package).
- **`localgpt` through Homebrew.** `brew install localgpt-app/tap/localgpt`, on macOS and Linux: a formula that installs the binary the npm package carries for the computer it is on, with completions for bash, zsh and fish, and no Node.
- **Audio models an agent gets as tools, once installed.** Four optional models that run on the CPU, offline, none installed at first: `stems` (Spleeter: a song as drums, bass, vocals and other, four WAVs that add back up to it, with each one's loudness per second), `notes` (basic-pitch: the notes played, with pitch, start, end and velocity), `tags` (CED-tiny: what a recording contains, from AudioSet's 527 labels) and `match` (CLAP: how well a recording fits each of several descriptions in plain English). `localgpt audio` lists, installs and removes them and runs each on a file; `localgpt world mcp` serves an installed model's tool beside the world's, writing what it makes into the world's `assets/`, and `localgpt audio mcp` serves them alone. Every file is pinned to a fixed revision and kept only when its SHA-256 matches, and each model's licence, its code's and its weights' apart, is shown before it is installed. They are a new crate, `localgpt-audio-models`, and the command line's `audio` feature, which is off unless asked for (`cargo install localgpt --features audio`): they run on ONNX Runtime, which has no build for an Intel Mac and whose Linux build needs glibc 2.38. A `localgpt` without them says where one with them is.
- **Audio, in the desktop app's bar.** The button lists the models with what each does, its download and its licence: Install fetches one, with its progress, and Remove deletes it. The window links no model runtime; the models run in the `localgpt` an agent starts. An Intel Mac has no button, since nothing there can run them.
- **`LocalGPT.app` carries `localgpt`.** The command line is inside the bundle (`Contents/MacOS/localgpt`) and first on `PATH` in the app's terminals, built with the audio models on Apple silicon. The bundle builds the app and the command line apart, so the window links no ONNX Runtime.
- **`localgpt gen …` reaches Gen.** The command line hands the arguments to `localgpt-app gen` (beside it, then on `PATH`, then in `/Applications`), else to `localgpt-gen`, and links no Bevy itself. The desktop app's binary takes `gen …` and `mcp-server …` before it opens a window, so one installed app is also Gen's MCP server: `localgpt gen mcp-server --headless`.
- **An entity's sound file plays.** An emitter whose source is a file streams it on its spatial track, and looping files of one length play in phase on one clock whenever each was added, so a song's stems placed as four emitters still add up to the song. `gen_audio_emitter` takes `{type: file, path, looping}`; a live canvas starts its entities' sounds, and a deleted entity's stops.
- **The scene outliner shows who is waiting.** A proposal waiting on an entity and an edit by another author are marked on its row in the desktop app's outliner.

### Changed

- **A receipt says what the world kept and this app will not run.** A batch that brings a trigger whose host action the app does not have, an `animate` it cannot perform, or an extension it has no code for commits as before, and its receipt now carries a warning ending `(carried-not-run)`, once, on the batch that brought it. An `ext-*` key no registry names — a misspelt `ext-cinematograpy` commits like any other, and makes an entity that is not a camera — is named as that, with the extension that was meant.
- **A refused value of the wrong type says where it is.** `op 0: /ModifyEntity/patch/material/color: invalid type: string "#ff0000", expected an array of length 4`: the JSON pointer an unknown field always had.
- **Document is the mode that was MD.** `crates/md` is `crates/doc`, its binary `localgpt-doc`, the app's flag `--doc` (`--md` still works), its docs `/docs/document/` and its asset override `LOCALGPT_DOC_ASSETS` (the old name is still read): localgpt.md is the previs page, and "MD" meant both.
- **`localgpt-previs` is `localgpt previs`.** Screenplay to board is a command of the one command line, and the crate is a library: `cargo install localgpt` where it was `cargo install localgpt-previs`.
- **A call with an argument the tool does not take is refused.** A tool read the arguments it knew and took its defaults for the rest, so a misnamed one was dropped and the call succeeded without doing what it asked: `gen_set_gravity` given `{"preset": "mars"}` answered "Gravity updated" and set Earth's. Every server now refuses an argument the tool's schema does not name, and the catalog in `AGENTS.md` is held to the schemas by a test.
- **A tool's error reaches the agent with its causes.** "opening x.wav: No such file or directory" where it was "opening x.wav": the reason is what lets an agent correct itself.

### Fixed

- **A drafted scene's singles crossed the line.** Each over-the-shoulder single stepped to its own right of the line between its two actors, so a shot and its reverse stood on opposite sides of it and both actors looked the same way across the frame. Every single now stands on the master's side of that line — over one right shoulder and one left — so a cut between them reads as the master set it. And with four speakers a single's camera stood inside a third actor: a camera now steps out of a spot another actor holds, or that leaves one on the line to the speaker, sideways then back to the nearest clear one. A test stages one to eight speakers, indoors and out, and holds every draft to the lint.
- **Overlapping tool calls took each other's answers.** Gen's answers carry no id, so two calls from stdio, HTTP or the relay could each get the other's, above all while a screenshot waited frames. A call now holds the channel from sending until its answer arrives.
- **A session resumed under a new name could not fold.** Its directory read as a legacy log: an empty base at revision 0 under a log that continued from the resumed head. The package is written before the log opens.
- **The five physics tools were listed twice.** `tools/list` showed 93 entries for 88 names, the older copies listed and never run; they went. And a gravity override on one entity, which worked, no longer answers "Unexpected response: Modified".
- **Verse's stems asked for a model that does not exist**, which ended the analysis worker on the first track with `ml` on; it takes the registry's default now. A sidecar's particle drift and section shifts are clamped like the rest of a recipe. And the model licences say what their sources say: CLAP's weights are Apache-2.0, not CC-BY-NC, and Demucs's author calls its weights' licence unclear.

### Security

- **Gen's HTTP MCP server answers only this machine.** CORS admitted any origin, so a web page open in a browser on the same machine could call Gen's tools on the loopback port. A request whose `Origin` or `Host` names another host now gets 403, and CORS admits only pages served from localhost or a loopback address.

## [0.6.0] - 2026-11-09

### Added

- **localgpt.world's gallery is made of `.world` packages.** Each curated world is a package under `worlds/<name>.world/`: its manifest in the format's canonical text, a `package.json` naming the bytes, and its assets content-addressed (`assets/<sha256>.<ext>`), so `localgpt world verify` holds for it. The viewer opens a package by its folder (`world.html?src=worlds/<name>.world`), the per-world page offers the zip the assemble step writes — the format's transport form — and the commands that open it in the desktop app or Gen, and `cargo xtask add-world` takes a manifest or a package and writes one (`--keep` stores sources that are web-sized already). The conformance scenes stay lone manifests, as the spec ships them; the two Markdown worlds left the gallery.
- **The swing, and pivots.** `swing` is a behavior: a pendulum, `amplitude × sin(2π × frequency × t + phase)` degrees about its axis through its pivot — a hanging sign, a bell, a seat. `spin` and `pulse` gain a `phase` (time already spent, in degrees) and a `pivot`: a point in the entity's local frame, metres before its scale, that stays where the authored transform put it while the rest turns or scales about it — `[0, -h/2, 0]` makes a wheel of a spin and keeps a breathing thing on the ground, `[0, h/2, 0]` hangs a swing from its top. Gen runs them, `gen_add_behavior` takes them, the timeline draws a swing's track, and a behavior kind this build does not know is carried through a world and saved back, never run (the format's rule for behaviors, since its crate's 0.5.0).
- **Every panel of the desktop app moves, hides and folds.** The world, the terminals and the timeline have tabs like the others, so any panel can be dragged beside another, over it as a tab, or off on its own. A tab's × hides its panel, and **Panels** in the top bar shows it again or puts every panel back where it began. The – at the right of a tab bar, or a double click on a tab, folds its panels to the bar, or in a row to a strip of their names; a click there, or dragging the folded panel's edge, unfolds them. The panels come back as they were left at the next launch (`<state>/app-layout.json`).
- **`cargo xtask rule`**: the all-Rust rule, checked. Nothing new in another language and no new crate on `wry`: the tracked files in other languages and the crates on `wry` are held against `xtask/rule.txt`, a list of what is not Rust yet that may only shrink (`--write` drops what has gone). CI's `rule` job and `cargo xtask verify --rust` run it.
- **`cargo xtask` is the one entry point for building and releasing; `bin/lg` went.** Run alone it lists its commands: `build`, `bundle`, `verify`, `fetch-assets`, `deploy` (`--dry-run` now needs no Cloudflare login), `assemble`, `add-world`, `sync-viewer`, `release-plan`, `trust-release`, `cask`, `fetch-clap`, `verse-bundle` and `live-smoke`. No shell script is left in the tree; the release and desktop workflows and CI's viewer job run the commands.
- **`cargo xtask bundle`**: `LocalGPT.app` and its `.dmg`, signed and notarized when the secrets are there, in Rust (it was `apps/app-desktop/macos/build-app.sh`; `bin/lg build bundle` and the desktop release workflow run it).
- **`cargo xtask fetch-assets`**: the shared CC0 pack and the starter tracks, copied once per machine, in Rust (it was `scripts/fetch-assets.sh`; `bin/lg fetch assets` runs it). From a worktree it finds the assets checkout beside the main one.
- **`cargo xtask verify`**: the CI checks on this machine, in CI's order, in Rust (it was `bin/ops/verify.sh`; `bin/lg verify` runs it).

### Changed

- **A package without a base snapshot opens.** `spec/package.md` lets a package whose log holds no edits leave `snapshots/base.json` out — a published world arrives that way, `package.json` and no history. The authority now takes `manifest.json` as that base and writes the snapshot, instead of refusing the package; with edits in the log and no base, it still refuses.
- **A behavior runs from the authored transform, in array order.** Every frame Gen puts an entity back where it was placed and applies its behaviors in the order they were added, each from what the ones before it left, as the format states: a spin now turns about the entity's own axis as the authored rotation laid it (it used to replace that rotation), a bob rides a wheel, and a seek lands on the same pose twice. The workspace is on the format's crate 0.5.0, and the vendored web viewer is its npm renderer 0.3.7, whose bob and pulse act the same way.
- **The desktop app's interface is drawn by the app, in Rust.** eframe owns the window and egui draws the panels — the terminals, the history as a graph with its playback, the timeline with its edits, the outliner and the inspector, the document with ⌘F's find, Open… and the top bar with the phone remote — as tiles to drag and resize, and Bevy draws the world into a texture one of them shows, on the same GPU device. The panels are one more client of the protocol the page spoke, so a paired phone, which keeps the page, sees what the window does. They are the same on macOS, Windows and Linux, where the page had no host. `LOCALGPT_APP_SCREENSHOT` now takes the shell's window. `docs/rfcs/authoring/all-rust.md` has the decision and the order.
- **The workspace is on Bevy 0.20** (wgpu 30), with avian3d 0.8 and bevy-tnua 0.33.

### Removed

- **The Gen and Verse landing pages.** `website-gen/` and `website-verse/` went: Gen, Verse and MD are modes of the one desktop app with their docs on localgpt.app, and the family strip on every site points at those docs now, as it already did for MD. The two hostnames had no DNS record in any case.
- **Harness-era documentation and the old app-site catalogs.** The archived assistant docs, completed roadmaps, superseded interface and MMO designs, old research and misleading case studies are out of the documentation tree; `docs/` now keeps 16 living references and active designs. localgpt.app leads with the native app and the current world workflow, without the duplicate ecosystem and competitor-comparison pages. Earlier documents remain in Git history.
- **The web page over the desktop window**, with its host: `LOCALGPT_APP_SHELL`, `LOCALGPT_APP_UI_URL` and `LOCALGPT_APP_UI`, `wry` and the hit-test view, and the page's desktop layout and design sheets (CodeMirror with them). What stays of `crates/app/ui` is the page a paired phone or tablet gets, until the same panels are built for the browser. The world-in-the-page measuring harness went too; tag `desktop-the-page` keeps the page as it was at its fullest.

### Fixed

- **A translucent colour with no alpha mode drew opaque.** The Bevy renderer now blends a material whose colour alpha is below 1 and that names no `alpha_mode`, as the format's conventions say and the web viewer did; `opaque` set still wins.
- **A first launch of `LocalGPT.app` opened nothing.** The bundle now carries the four CC0 starter tracks, in `Resources/starter` (in `Resources/assets` they would hide the shared pack's models from every song's world), and the release workflow fetches them from the asset repository.
- **A terminal in an app opened from Finder started in `/`.** The starter song's terminals open in its world's folder, as any song's do; with nothing open, the folder the app was started in, but never the root, where Finder starts an app: the home folder then.
- **A document opened in place of another** sent the page the new outline over the old document's text, until the file was reloaded: each document's text now has a revision of its own.

## [0.5.0] - 2026-11-04

### Added

- **Your coding agents, in the desktop app.** Terminals in the page, each a full terminal (xterm.js over a PTY) running your login shell in the folder of what is open, with `LOCALGPT_WORLD_DIR` set on a live package, so an agent started there finds the world's `AGENTS.md` and endpoint. You type the agent's command; the app knows no agent by name and holds no keys, models or settings.
- **The timeline**, across the desktop app's window in every mode: the world's clock — the song's waveform over its bars and sections, the shots with their frames, the tour, what the song moves and the ambience — played, looped, zoomed and moved through from the page, and the world shown at the playhead; the eye hides what a modulation or behavior track moves. On a live canvas a drag trims or moves a shot (where two meet, the cut rolls), recuts the song's sections along the ruler, or holds a tour's stop longer, snapped to beats, sections or cuts, and lands as one history entry through the authority; with review on, an agent's proposal waits there, dashed, for Accept or Reject. The clock is the song's position while it plays, else the app's own; `localgpt-world-audio` and Gen's audio engine can now seek and mute the song.
- **`ModifyWorld` on a live canvas**: agents, and a person's edits from a panel, change a world's scene-wide fields — its song, tours, environment, camera, avatar — through the authority. A song's file is stored like any asset, and a partial patch merges, so an agent can send just a soundtrack's `sections`. The folder's `AGENTS.md` says how to give a world its song.
- **The outliner and the inspector**, in a tab of the desktop app's left panel beside the history: the world's things as a tree read from its document — found by name or by kind, opened to whatever is selected, the eye hiding a thing in the window alone — over the selected thing's fields. On a live canvas a name, a transform, visibility, a shape's sizes, a material's colour, roughness and metallic, and a light's colour and intensity edit: a drag on a number scrubs it with the world following, a click types one, and letting go is one entry in the history for every selected thing, through the authority the agents use; a refusal is said under the field. A light's range, cone and shadows, a glow, a camera's lens and aim, a shot's place on the clock and a sound's volume and reach edit the same way, and a behavior's × takes it off. A row dragged onto another goes inside it, standing where it stood (⌥ keeps its offset), and beside one joins what holds that row. What an agent just changed is marked with who, row and fields, and what a waiting proposal would change is dashed under its name; what the song moves links to its track on the timeline. A held drag is shown on the canvas through `live::patched_entity`, the authority's own fold of a `ModifyEntity` patch, so what is shown is what the commit makes.
- **Design sheets for the interface** (`npm run design` in `crates/app/ui`): static pages drawn with the app's own components and fixtures, reviewed before anything is wired. The first is the timeline — the song, shots, tour, modulations, behaviors and ambience on one clock, across the window's whole width; the second, the outliner and the inspector.
- **A phone or a tablet as a remote for the desktop app.** Turned on from the top bar's Phone button and paired once by a QR code, a phone's or a tablet's browser on the same network gets the app's own page, laid out for one hand. It has the terminals, with the keys a phone lacks and a box to write or dictate a prompt; the world as frames read back from the window, with the shots to look through; the history and its transport; and a waiting proposal to accept or reject. A tablet shows the world and the terminals at once: side by side when it is turned, the world over the terminals when it is upright, chosen by the page's width and never its height, which the keyboard takes. A device that arrives late is sent each tab's screen, not its history, and a tab's PTY takes the size of whichever page typed into it last. The device keeps a key of its own and the app keeps only the key's hash. It is plain HTTP on port 9880, for a network you trust or a VPN you run. `docs/rfcs/authoring/mobile-remote.md` has the design.
- **`localgpt world` works on an open world, and is how an agent with a shell edits one.** While an app holds a package, every command is a call to its API, where a write used to refuse: the app commits, and the CLI never opens the package itself. New commands read and ask what the API could and the CLI couldn't — `show` (the world at an entry, a line per entity), `get` (entities as JSON, what a patch changes), `redo`, `screenshot`, `selection`, `goto` and `proposals` — beside `--json` on each, `log --last`, `submit --expected-revision`, and `undo --own`/`--at`. A commit prints the same receipt whoever made it, the app or the CLI with nothing open. The folder is the first argument, else `$LOCALGPT_WORLD_DIR`, else the world the shell is in; the desktop app's agent tabs set it, and `$LOCALGPT_WORLD_AUTHOR` to the agent's name. A new package's `AGENTS.md` teaches these commands, with the API underneath for programs; the token stays in `.live/endpoint.json`, out of command lines and transcripts.

- **`localgpt-world-agent::mcp`**: the `Tool` trait and the stdio MCP server (and, with `mcp-http`, the streamable HTTP transport) that `localgpt world mcp` and `localgpt-gen mcp-server` serve their tools through, moved out of `localgpt-core` as the harness RFC planned; and `paths::Dirs`, the app directories (`~/.local/share/localgpt`, `~/.local/state/localgpt`, moved by `LOCALGPT_DATA_DIR`, `LOCALGPT_STATE_DIR` and `LOCALGPT_PROFILE`), so Gen and the app resolve them without core.

### Changed

- **The desktop app's interface is one web page over the world** — React, Tailwind, CodeMirror and xterm.js in a transparent web view over the Bevy viewport, carried inside the release binary (`crates/app/ui`). The world is drawn natively in the page's hole, and a click there goes to it. The document panel (outline, place card, the text in CodeMirror), the history as a graph with its own transport, the timeline and Open… are the page's. macOS for now; on Windows and Linux the window shows the world alone until their hosts land. `apps/app-desktop/macos/build-app.sh` builds the page first and needs node 22. The decision is `docs/rfcs/authoring/the-page.md`.
- **A live canvas performs its document's song**, as a loaded world does: the soundtrack's file in the package's `assets/` plays, and its curves drive the modulations.
- **`localgpt-gen` takes no prompt of its own.** It draws no panels and runs no model: an agent outside drives the window — `--mcp-relay` with `mcp-server --connect` as the agent's process, `mcp-server` as the agent's own window (`--headless` for none), or a live package's API with `--live`. Its settings keep only what was opened last. The windowed app is `localgpt-app`.
- **The desktop app's terminals are plain.** A tab is the login shell, labelled with the title its program sets; nothing in the app or the page names an agent, launches one, or reads one's output for its turns. `LOCALGPT_APP_UI_OPEN=terminal` and `?open=terminal` open a tab at start.

### Fixed

- **A room's PIN can't be guessed through the relay, or at all.** A relayed guest is let in by the invite link's 128-bit token alone, never the six-digit PIN, since anyone with the room code can open a relayed connection; a refused hello now ends a relayed connection as it ends a direct one (the relay client sends the close on, and the relay acts on it); and after five wrong PINs a session stops taking the PIN, the invite link still working. Before, a relayed guest could present the PIN on one connection as often as it liked.
- **The live API's token can be neither guessed nor read by another user.** It is 128 random bits, where it was a hash of the process id, the time and the folder. `.live/` is now the owner's alone (0700), and so is `endpoint.json` (0600). The token rides a query string only to `GET /board`, the page a person opens in a browser.
- **A live package's `manifest.json` carries every scene-wide field its log changes.** The head was composed with the base's ambience, tours and song, so a committed `SetAmbience` never reached the file.

### Removed

- **egui and the `bevy_ui` chrome**: `bevy_egui` and the `feathers` feature, Gen's inspector (outliner, detail panel, world bar), gallery, shot strip, review bar, history rail and history panel, and the app's egui panes. Selection, the canvas's gestures and keys, review by Enter and Esc, shot look-through, and the remote inspector's WebSocket stay. `GET /widgets` went with the widgets.
- **The app's half of the harness** (`docs/rfcs/authoring/the-harness-goes.md`): the prompt panel, the model menu, `--prompt`, `--tools`, `mcp-server --connect` and the Collaborate section; and Gen's desktop mode, `--desktop`, with the viewer's prompt panel. Collaboration stays on `localgpt-gen --host` and `--join`; document authoring went with the rest of the harness (below).
- **herdr as the pane host**, and `GET /agents`: the app hosts the terminals itself.
- **The mobile apps and the harness's unused crates**, ahead of 0.5.0: `apps/apple`, `apps/android` and `localgpt-mobile-ffi` (a phone is now a remote for the desktop app); `localgpt-server` and its web UI (`apps/web`); `localgpt-bridge` and `localgpt-bridge-cli`; `localgpt-cli-tools` and `localgpt-sandbox`, so Gen's chat has no shell or file tools; and `bin/lg build mobile`. None of them is published again.
- **Core's on-device embeddings and its daemon's pieces.** fastembed and ONNX Runtime, llama.cpp embeddings and sqlite-vec left `localgpt-core`, so no default build needs ONNX Runtime and the CI action that installed it went: memory searches by keyword, or through an embeddings API when `memory.embedding_provider` is `openai` or `gemini`, and an old config's `local` reads as `none`. Heartbeat and `HEARTBEAT.md`, cron, hooks, the outbox, dreaming, the device key, the protected-files list, `AgentHandle` and the config watcher went too; a config that still has `[heartbeat]`, `[server]`, `[sandbox]`, `[cron]` or `[hooks]` loads, and those tables are ignored.
- **The coding agents as model backends.** The `claude-cli`, `gemini-cli` and `codex-cli` providers ran Claude Code, Gemini CLI or Codex as a subprocess for its login; with them went their config tables, the `/effort` command, the CLI session ids in the session store, and everything Gen did for them alone — the MCP config it wrote into the agent's subprocess, the relay it started when the model was one (`--mcp-relay` still starts it for any MCP client), the installed-agent entries in its model menu and its "install the CLI" hint. No agent is embedded, and nothing treats one agent differently from another: an agent runs in a terminal, and edits a world through its API.
- **The harness, whole: `localgpt-core` and every model provider.** The crate went with everything in it — the eleven API providers, the agent loop, config and `config.toml`, memory, media, security, the MCP client — and with it Gen's agent loop, its in-process GGUF (`local-llm`, `local-llm-metal`), `localgpt-gen headless --prompt`, `localgpt-gen control`, the experiment queue and its three tools, the tool profiles (`--tools`), the model menu's remains, the room's prompt worker (`--remote-tools`; a guest's prompt is now refused by the authority with the reason, and a `--join` terminal's lines are chat), and the app's document authoring with its `--no-author` flag and Author toggle: a place a model built comes from MD's sidecar beside the document, written by `localgpt-md --generate` or by an agent on the file. Nothing in LocalGPT runs a model, holds a key or takes a model's parameters; the agents come from their makers and bring their own. `localgpt` is `world`, `world mcp` and `completion`. The assistant's documentation pages went from localgpt.app with it.
- **The local models, the services and the SpacetimeDB module**, the same day. MD's and Verse's `llm` tiers (a GGUF in-process through mistral.rs, with `localgpt-md --generate`, the agent protocol and interpreter in `localgpt-world-agent`, Verse's agent executor and the scene builds it cached, and `scripts/fetch-model.sh` with `LOCALGPT_LLM_DIR`): a document's places and a song's recipe are still read from the sidecar beside the file, which an agent working on it writes, and Verse clamps a recipe on read. Gen's service-backed tools: `gen_generate_asset`, `gen_generate_texture` and `gen_generation_status` (a model server), `gen_set_npc_brain`, `gen_npc_observe` and `gen_set_npc_memory` (Ollama, with `npcs.ron` and world-types' NPC brain types) and `gen_preview_world` (ComfyUI), with every `LOCALGPT_GEN_*` service variable; `gen_render_depth` stays, and 88 tools remain. `crates/spacetime`, the cloud-room authority that was never joined from a client, and its inference queue. Verse's `ml` tier (CLAP moods, Demucs stems) stays: audio analysis, not a language model.
- **The world-templates catalog on localgpt.app**: thirteen pages that promised a console Gen never had and features it doesn't have. The docs and the landing pages now describe what the apps do — the agents outside, 88 tools, no model — and the assistant is named only as what the `localgpt` binary was through 0.4.2.

## [0.4.2] - 2026-10-30

### Changed

- **Open World Format 0.4.0** — the workspace rides the `openworldformat` 0.4.0 crate and the npm 0.3.6 renderer. Gen and the other Bevy apps draw the new `Prism` shape (three to eight sides, as the format's geometry table states it), the icosahedron is built on the golden rectangles the table names rather than Bevy's vertex-up one, and the web viewer lays the torus flat in the XZ plane like every other renderer. The live authority labels the AI's builds on a guest's behalf with the format's `author.source = "ai"`.

### Deprecated

- **The assistant is in its last release.** `chat`, `tui`, `ask`, `daemon`, the memory workspace, heartbeat and cron, the shell sandbox, the HTTP and OpenAI-compatible APIs, the bridges, `mcp-server` and the eleven providers — `localgpt-core`, `-server`, `-sandbox`, `-cli-tools`, `-bridge` and `-mobile-ffi` — go in 0.5.0, with the desktop app's prompt panel and model menu: the coding agents are the better harness, and a world is edited from outside the window through the shim. The CLI keeps `localgpt world` and `localgpt world mcp` and gains `doctor` and `setup`. `cargo install localgpt --version 0.4.2` keeps the assistant. The reasons, the fate of every crate and the order of the work are in `docs/rfcs/authoring/the-harness-goes.md`.

### Security

- **JWT signing moved to the AWS-LC backend** (`crates/core`) — `jsonwebtoken` ran on `rust_crypto`, which brought the `rsa` crate, whose private-key operations are not constant-time (RUSTSEC-2023-0071, no fixed release), and an ECDSA stack over `crypto-bigint` 0.5 (RUSTSEC-2026-0387). The Vertex AI provider's RS256 signing now runs on AWS-LC, which builds for every target core supports, iOS and Android included; `rsa`, the ECDSA crates and their two advisory ignores are gone. A test signs with a PKCS#8 key made at test time and verifies the assertion. Also updated: `rustls-webpki` 0.103.16 (RUSTSEC-2026-0382), `webpki-roots` and `webpki-root-certs` 1.0.11 (RUSTSEC-2026-0383), `ctutils` 0.4.5 (RUSTSEC-2026-0385), `tokio` 1.54.1 (RUSTSEC-2026-0386: `AsyncFd`'s safe constructors violate I/O safety; nothing in the workspace calls them), and the yanked `clipboard-win`.

## [0.4.1] - 2026-10-19

### Added

- **Releases publish from CI (`.github/workflows/release.yml`)** — pushing a signed `vX.Y.Z` tag publishes the workspace's crates to crates.io through Trusted Publishing, with no token in the repository: the tag is checked against the version, crates already up at it are skipped (`scripts/release-plan.py`, so a rerun finishes a partial publish), the rest are built from their packages and then uploaded in dependency order. `scripts/trust-release-workflow.py` registers the workflow on every crate through crates.io's API. A crate's first release still needs a token, which the workflow takes from the `CARGO_REGISTRY_TOKEN` secret when one is set. 0.4.1 is the first release cut this way.

### Changed

- **Every crate's page on crates.io** — the nine crates that had none (`localgpt-bridge-cli`, `localgpt-cli-tools`, `localgpt-previs` and the six world crates) have a README, and all sixteen published crates name the homepage, keywords and categories.

## [0.4.0] - 2026-10-17

### Added

- **A person edits the live canvas (`crates/gen/src/gen3d/canvas_edit.rs`, `crates/gen/src/inspector/`)** — the inspector's detail panel edits every field of the selected entity (name, transform, shape, material, light, behaviors and their targets, audio, mesh, parent), the outliner reparents by drag and offers duplicate, delete, unparent, group and focus from its context menu, and the viewport has handles: three arrows to move along an axis, three rings to turn about one (red X, green Y, blue Z), a cube for uniform scale, with grid and angle snapping (`Y` toggles, Cmd/Ctrl held inverts), key nudges and turns, Shift- or Cmd/Ctrl-click multi-selection, Cmd+G grouping, Cmd+D duplication and Delete. Every gesture is one batch through the same authority the agents use, so it lands in the history as one entry, is undone with Cmd+Z, and is rolled back when the authority refuses it. `--review` shows an agent's batch on the canvas before it commits (Enter accepts, Esc rejects, or the bar's buttons), a batch may carry an `expected_revision` and gets a receipt back, and the bottom bar keeps camera bookmarks as a `bookmarks` tour in the document. The fly camera's descend key moved from Shift to Q, freeing Shift for selection. `L` switches the handles to the entity's own axes, an Alt-drag of an arrow scales along that axis alone, a drag from empty space (or a Shift-drag from anywhere) box-selects what it encloses, and Alt + right-drag orbits the camera around the selection. Undo is per author: Cmd+Z takes back the person's own newest change (Cmd+Alt+Z anyone's), Cmd+Shift+Z redoes it, and the API gains `POST /redo` and an `own` flag on `/undo`; an own undo that a later batch built on is refused naming that entry. A direct write to `manifest.json` is put back as before and now noted in `.live/refusals.jsonl` (`GET /refusals`) and on the bottom bar. A `git checkout` under the open app is followed within a guard tick, a replay loads each commit's own assets, and committed audio, mesh-asset, modulation and camera ops reach the open scene. `scripts/live-smoke.py` drives all of it with a synthesized hand (`LOCALGPT_SYNTHETIC_INPUT=1`, `POST /input`), on a `--git` world for the checkout and replay checks. `GET /selection` reports the primary as the scene draws it (`scene`: local and global transform, the pose as rendered after modulation, modulation and behavior counts) and the modulation clock, so a driver without eyes can check what a person would see. Rides `openworldformat` 0.3.6, whose validation warns about a behavior whose target is gone, so the canvas and the inspectors show it.
- **Screenplay PDFs draft (`crates/previs/src/pdf.rs`)** — the file that gets sent around reads on localgpt.md and in `localgpt-previs`: the PDF's text layer (`pdf-extract`, pure Rust, WASM too) is read back into elements by where each line sits on the page — the columns learned per document, since every app sets them a few points apart — with scene numbers from the margins, page furniture dropped, and a one-column print of a Fountain file handed to the Fountain parser as it is. The page's lines are the script's lines, so the page-time estimate reads a PDF the way a page is read. A scan is refused as a picture of a script, a `.pdf` that isn't one in its own words, and the page caps PDFs at 300 pages. Tested against a corpus of one script through five generators (`crates/previs/samples/pdf/`): the page's PDF sample drafts to the same board as the Fountain, Final Draft and Markdown samples, byte for byte. The page now reads every file as bytes (UTF-16 by its byte-order mark too) and reloads its WASM after a trap, since a PDF beyond the reader can take the module with it.
- **Final Draft files draft (`crates/previs/src/fdx.rs`)** — a `.fdx` is read as Final Draft saved it: the typed paragraphs (scene headings with their scene numbers, characters, parentheticals, dialogue and dual dialogue, transitions, action; acts as sections, script notes as notes) map to Fountain and draft through the same parser, so the file a director actually has goes onto the localgpt.md page and into `localgpt-previs` without an export step — and XML at the head is Final Draft whatever the file is called, while XML that isn't is refused in its own words. Action is re-wrapped at a screenplay page's 61-character column before timing, so the same screenplay as `.fdx`, `.fountain` and `.md` drafts to the same board, byte for byte (the three samples, checked in the crate and on the page). The Fountain parser gains the `!` (forced action) and `@` (forced cue) escapes the mapping leans on.
- **localgpt.md is the previs page (`website-md/`)** — drop a screenplay, get the board in the tab: `crates/previs-web` is `localgpt_previs::draft` as WASM (the same function the CLI writes to disk, factored out of `main.rs`), so a director with script pages gets a set, stand-ins and coverage per scene, the shot list and the printable board with nothing to install and nothing uploaded; the page shows the board and offers it, the shot list and a zip of the `.world` packages as downloads. It reads Markdown script pages as well as Fountain (`crates/previs/src/markdown.rs`: a heading that reads `INT.`/`EXT.` is the scene, `**MAYA:**` opens dialogue, front matter is the title page, Fountain inside passes through), and the same screenplay both ways drafts to the same board, byte for byte; `localgpt-previs` takes `.md` too. Per `docs/world-strategy.md` §15 it replaces the drop-a-Markdown-file-walk-it page at that domain: that page and `crates/md-web` are removed, and walking a document stays in the desktop app. Checked headlessly in the `viewer` CI job.
- **Browser guests for Gen sessions (`--web`)** — a hosting Gen serves a join page and a WebSocket endpoint on the session port and prints an invite link; anyone on the network opens it in a browser (nothing to install), sees the same world live, walks with a labeled avatar, chats, and prompts the room's AI through the same job queue native clients use. Every change to the world — tool calls, inspector edits, undo/redo, world loads — streams to guests as world-types `EditOp`s, because the host projects its scene into the shared document and diffs it ~4 times a second.
- **`localgpt-world-sync`** — the collaboration core with no Bevy and no I/O: the shared world document (atomic, validated `EditOp` application with subtree deletes), the scene→ops diff, the versioned JSON wire protocol, and the room authority (peers, roles, revisions, presence, chat, prompt queue). `crates/world-sync`.
- **The world bar on Bevy's own widgets (`crates/gen/src/inspector/world_bar.rs`, feature `feathers`)** — the egui bar rebuilt on `bevy_ui` + `bevy_feathers` behind a feature flag, the priced spike `docs/rfcs/authoring/egui-or-not.md` asked for; the egui bar stays and the flag chooses. The harness seam came first: `GET /widgets` now reports every visible `bevy_ui` node that carries a `Widget` name beside egui's rectangles (`crates/gen/src/ui/widgets.rs`), the history rail and its rows report through it, and the pointer over any named `bevy_ui` chrome counts as over a panel, so a click on the rail no longer reaches the scene behind it. The smoke drives either bar by the same names.
- **Five more surfaces on Bevy's own widgets, behind `feathers`** — the review bar (`crates/gen/src/gen3d/review_ui.rs`), the selection box, the gallery (`gallery_scene.rs`, with a filter field whose keys stay in the field: `crates/gen/src/ui/focus.rs`), the shot strip (`shots_scene.rs`: thumbnails, look-through, drag to a gap to reorder, boards) and the outliner (`crates/gen/src/inspector/outliner_scene.rs`: the same tree, drag to reparent, the context menu, search, folds, visibility), each a scene (`bsn!`), each driven by the smoke under the same widget names as the egui one. The detail panel and the chat panels stay on egui; the default build is unchanged. `docs/rfcs/authoring/egui-or-not.md` keeps the stages. Also: `docs/rfcs/authoring/blender-lessons.md`, a reading of Blender's source for what its editor does that these should.
- **The history panel (`crates/gen/src/gen3d/history_panel.rs`)** — `H` opens the log as a graph above the bottom bar, in place of the rail: every entry a node left to right in write order, one lane per branch with a line to its parent, the head and the entry on screen ringed, authors by colour, the turns herdr saw as ticks, and the message of the entry under the pointer below. A click on a node seeks there, the scrubber under the graph seeks as it is dragged, and play walks the entries in write order at 1x to 8x, at a fixed pace or at the pace they were written, so a person watches the world being made. Every move is a seek, the path `POST /goto` takes, so nothing is written, on any world, git-backed or not; `GET /log` reports `current` so a driver can follow. Plain `bevy_ui` in both builds, and `scripts/live-smoke.py` drives it on each.
- **herdr as the pane host (`crates/gen/src/gen3d/herdr.rs`)** — when herdr's socket answers, the bottom bar's "agent" menu opens a pane in the world folder (a shell, or one of the coding agents on the path, started through herdr's own starter, which waits until the agent is ready and labels the pane) and the canvas follows that pane's agent status over herdr's event subscription: `blocked` lights the bar ("claude is waiting for you", click to bring the pane to the front), a turn that ends marks the history rail between the entries, and `GET /agents` reports all of it. Without herdr nothing shows. `scripts/live-smoke.py --herdr` checks it against a headless herdr of its own.
- **The live authority runs the format's authoring outcome suite** (`crates/world-agent/tests/authoring_outcomes.rs`) — a vendored copy of the spec's `conformance/authoring/cases.json`, every case through `LiveWorld::submit`, so what a batch commits here cannot drift from the reference crate's ingest (names bound to ids in every marked field, merged patches carried whole, refusals with a reason per op, warnings on the receipt).
- **`EntityPatch.modulations`** — entity modulation stacks can now be patched like every other field, so live sync and diffs cover them.
- **Cloud rooms in the SpacetimeDB module** — `submit_ops` and `undo` reducers apply committed ops to the `world_entity` table through the same `localgpt-world-sync` document and validation as a LAN host, with an op log (`world_op` table) and per-author undo stacks. Native-tested and wasm-verified; client SDK wiring is next.
- **Internet invite links (`--relay`)** — `localgpt-relay` (new small binary) forwards WebSocket frames between a NAT'd host and its guests by room code without ever holding world state; `--host --relay <url>` prints a public invite link, and relay and LAN guests share the room.
- **Guest editing (`--web-edit`)** — browser guests can join as editors: click to select, drag to move, `Q`/`E` rotate, `+`/`-` scale, `Delete` remove — validated by the room authority, visible in the host's window and to every guest, and undoable per author.
- **Session history, per-user undo and time-lapse replay** — every web session appends committed batches to `<workspace>/sessions/<name>/ops.jsonl`. Guests undo their own builds (including ones the AI made for them — prompt builds are attributed to the asker) with `/undo` in chat; `--host --web --resume <session>` restores a room from its log; `localgpt-gen --replay <ops.jsonl>` rebuilds a world batch by batch in the window. Undo, guest edits and resume rebuilds apply to the host's live scene through a new ops→scene applier (`gen3d/ops_apply.rs`), so the projection no longer "heals" them back.
- **Fully offline web sessions** — the join page's three.js (r170) is vendored and served by the host (`/vendor/…`), so a guest needs nothing beyond the link: no CDN, no internet. Verified with all external requests blocked in headless Chromium.
- **One world format for Gen, MD and Verse** — `localgpt-world-types` gains `ModulationDef` (an entity parameter bound to a runtime signal: soundtrack energy, beat, bass/highs, a stem, an oscillator or a constant) and `SoundtrackDef` (the song a world performs to, as analysis curves with an optional audio file), `validate_manifest`, a `schema` feature that writes `world.schema.json`, and reference worlds under `crates/world-types/conformance/` covering every shape, material feature, light, behavior, tour and modulation.
- **`localgpt-world-bevy`** — the one Bevy mapping of the format (meshes, materials, lights, environment, camera), used by Gen and by LocalGPT MD. Every parametric shape is centered and fits `Shape::local_aabb_half`, checked by tests.
- **`localgpt-world-export`** — the web side of the format with no Bevy dependency: `js/world-viewer.js`, a data-driven three.js renderer of manifest JSON (behaviors, procedural audio, tours, modulations, soundtrack playback, glTF mesh assets, an embed API), plus `generate_html` (Gen's `gen_export_html`, MD's `--export x.html`) and `to_json`. localgpt.world serves the same viewer.

### Changed

- **`openworldformat` 0.3.5, viewer 0.3.4 — cameras track actors by entity** — `ext-cinematography` 0.3's `aim_entity` and `focus_entity` arrive: the drafted singles aim and focus at their speaker's head by entity, so "move Maya a step left" keeps 1B on her; the shot list, the board, Gen's look-through and thumbnails resolve a shot's view in the world (`shot_camera_in`, origins through parents); and the agent prompt knows the two fields ("stay on her").
- **`openworldformat` 0.3.4, viewer 0.3.3** — the workspace pins the crate at 0.3.4 and `world-types`' copy of the `ext-cinematography` math is gone: `wt::cinematography` is the crate's module (cameras, frames, the shot list, the conformance outcome runner) plus the writer-side helpers LocalGPT needs (`default_camera`, `camera_json`, `view_from`). The vendored viewer is openworldformat 0.3.3, which looks through a shot (`opts.shot`, letterboxed to its frame) and imports `./cinematography.js` for the math — so `scripts/sync-viewer.sh` now vendors both files, the session servers serve `/cinematography.js` next to `/world-viewer.js`, exported pages and the previs board map the relative import to an inline `data:` URL, and both websites assemble both files.
- **Previs boards read at a glance** — each stand-in has a pale face on the front of its head, so eyelines read; a single is a proper over: the camera 0.8 m behind the partner and 0.6 m to the side, their head on the near edge and the speaker's head on the far third; interiors are lit flat and bright.
- **The web renderer moves upstream** — `js/world-viewer.js` is now a verbatim vendored snapshot of the [`openworldformat`](https://www.npmjs.com/package/openworldformat) npm package (0.2.0), synced by `scripts/sync-viewer.sh` from the registry tarball and drift-gated in the `viewer` CI job. Renderer logic changes ship in the openworldformat repository, release on npm, then flow back — this repo stops being the place the renderer is edited. The 0.2.0 sync brings: `mesh_asset.fallback` placeholders that render the declared shape with the entity's material while the mesh loads (and keep it on failure), a punctual-light budget (16, least-priority hidden, ties in document order), and null guards on fog density and audio bins. Embedded HTML grows ~11 kB, almost entirely JSDoc.
- **The collaborative spec is v2** — `docs/rfcs/multiplayer/collaborative-world-engine-architecture.md` now describes the op-based document model (sync the world format, one authority per room, WebSocket baseline, browser guests) with phases through relay, persistence and guest editing, replacing the ECS-replication-first plan.
- **Gen renders through the shared mapping** — `gen_export_html` now emits the shared viewer with the manifest as JSON instead of generated per-entity JavaScript; pyramids are centered like every other shape (their base was at the origin), the torus no longer swaps its radii, and the wedge is a ramp (a right-triangle profile extruded along Z) in every renderer. Colour fields are documented as they were always read: `color`, light and environment colours are sRGB-encoded, `emissive` is linear.
- **Policy file renamed `LocalGPT.md` → `POLICY.md`** — the workspace security-policy / standing-instructions file is now `POLICY.md`, avoiding the name collision with the LocalGPT MD app (md.localgpt.app). Existing `LocalGPT.md` files keep loading when no `POLICY.md` exists and stay on the agent write-deny list; new workspaces get a `POLICY.md` template. The CLI subcommand is now `localgpt policy` (alias `md`), and the mobile FFI exposes `get_policy`/`set_policy` (with legacy-name fallback).
- **Gen upgraded to Bevy 0.19** — `bevy` 0.18→0.19, `bevy_egui` 0.39→0.40 (egui 0.34), and `avian3d` 0.6→0.7. The `physics` feature now provides avian3d rigid-body physics only; the bevy-tnua floating character controller moved to a new off-by-default `character-controller` feature, pending a Bevy 0.19-compatible `bevy-tnua` release (the player falls back to a transform-based controller until then).
- **Workspace dependency upgrades** — major-version bumps across the workspace: `rusqlite` 0.38→0.40, `ron` 0.9→0.12, `jsonwebtoken` 9→10 (now on the `rust_crypto` backend), `hmac` 0.12→0.13 with `sha2` 0.10→0.11, `tiktoken-rs` 0.9→0.12, `croner` 2→3, `cpal` 0.17→0.18, `rustyline` 17→18, `splines` 4.4→5.0, `eframe` 0.33→0.34, `interprocess` 1→2, and `tokio-tungstenite` 0.26→0.29, plus all semver-compatible updates via `cargo update`. The bridge IPC layer migrated to the `interprocess` 2.x `Name`/`ListenerOptions` API with built-in cross-platform peer-credential lookup.

### Fixed

- **A press on a handle could also start a box selection** (`crates/gen/src/gen3d/canvas_edit.rs`) — the handle, pointer and key systems were listed in a tuple inside the chain but never chained themselves, so Bevy was free to run the pointer system first; it then saw a press on nothing and began a marquee, and the release that ended the handle drag emptied the selection. Which order Bevy picked depended on what else was in the schedule, so the bug surfaced only when systems were added this week. The three run in order now.
- **The bottom bar's right half was under the inspector panel** (`crates/gen/src/inspector/mod.rs`) — egui laid the world bar out after the right-hand detail panel and under it, so with the full inspector open the review checkbox, the bookmarks menu and the status line sat behind the panel, unreachable. The bar is drawn first now and spans the window; the side panels take the height above it. Found by the smoke's first click on the bar by name.
- **The history rail hid under the inspector's detail panel** (`crates/gen/src/gen3d/history_rail.rs`) — the rail floated at the window's top right, where egui's detail panel drew over most of it. It now keeps clear of that panel, and with the full inspector open it docks above the bottom bar and shows three rows instead of sixteen, without the key hints, so the middle of what is left of the viewport stays free — for the eye, and for the pointer, since chrome now blocks the handles under it.
- **Nothing drawn on `bevy_ui` showed in an offscreen render** (`crates/gen/src/gen3d/live.rs`, `offscreen.rs`) — `bevy_ui` draws through the camera that targets the primary window, and with `LOCALGPT_OFFSCREEN_SHOTS=1` (or `--headless`) no camera does, so the history rail was laid out against nothing and left out of every screenshot the smoke took. The retargeted camera is the default UI camera now.
- **An orbit or look-at bound by id circled the origin or did nothing** (`crates/gen/src/gen3d/behaviors.rs`) — the behavior tick knew its targets by name only, while every committed reference converts to an id key (the format's log carries ids), and entities with no behaviors of their own were not in its map at all; so in every world loaded from disk an orbit around an entity circled the world origin and a look-at never turned. Every entity is now registered under its name and its id. Found by the second cold agent run, whose moon circled the origin instead of the lantern.
- **Live API: a behavior target sent by name committed as the name** (`crates/world-agent`) — the authority's intake bound only an op's `id` and `parent`, so `{"LookAt": {"target": "bench"}}` was logged with the string, the fold bound it, and `GET /verify` reported the entity as differing from its history. Every marked reference (behavior targets and centers, a camera's `aim_entity` and `focus_entity`, the avatar's model) now binds at intake through the format crate's one list, and a name nothing has refuses the batch, naming it. Found by a cold run of a fresh agent on `AGENTS.md` alone, which also drove a dozen additions to that guide, `GET /world?tip=current`, `goto {"tip": "head"}`, `/world` printing f32 fields as `manifest.json` does, and a check the committer runs before every write: the entry as it will be logged must fold back to the world it made, or the batch is refused naming the entity.
- **A package drafted elsewhere opens live with its guide** — `LiveWorld::open` now furnishes any package it opens with `AGENTS.md` and `assets/` when they are missing, not only the ones it made itself: a previs draft (four files from `localgpt-previs` or the localgpt.md zip) opened with `localgpt-gen --live` printed "see AGENTS.md" and had none for the agent to read.

### Security

- **Unpacking a zipped `.world` could write outside its temporary folder** (`crates/world-agent`) — Gen's replay of a `.world` archive and a web session resumed from one unpack it with `extract_zip`, which ran zip 6's `extract`: an archive's symbolic links could point out of the destination, permissions were applied through them, and SUID/SGID bits were kept (RUSTSEC-2026-0367, -0368, -0369). world-agent is on zip 9, whose `extract` confines all three. The one zip below 9 left in the tree is candle-core's, in the local-llm tier, which reads and writes model archives and never extracts; `deny.toml` records that, to be dropped when candle moves to zip 9.

## [0.3.6] - 2026-04-12

### Added

- **Memory Wiki** — structured knowledge management with claims, evidence chains, and staleness tracking.
- **Active memory recall** — agent automatically recalls relevant memories before replying.
- **Dreaming memory consolidation** — background process consolidates and deduplicates memories, wired into heartbeat runner.
- **Compaction checkpoints** — session restore points created during context compaction.
- **Model cost tracking** — per-session token usage and cost tracking.
- **Elevated permission mode** — approval gate for dangerous tools with `StreamEvent::ApprovalRequired`, HTTP approve endpoint, and loopback auto-approval.
- **TLS for HTTP server** — auto-certificate generation, `cert` CLI commands, and `--no-tls` flag.
- **Durable outbound message queue** — SQLite-backed outbox with retry, wired into Telegram bridge send path.
- **Claude CLI effort configuration** — configurable effort level (`low`/`medium`/`high`/`max`) with `/effort` slash command for runtime switching.
- **Gen MCP multimodal input (AI3)** — image-guided world generation tools.
- **Gen MCP HTTP transport** — compliance metadata, starter templates, and AGENTS.md.
- **Gen MCP tool annotations** — Dockerfile, Smithery config, and privacy policy for distribution.
- **MCP conformance tests** — test suite, case study docs, and composable agent guide.
- **Heartbeat gen experiment dispatch (H2.5)** — localgpt-gen subprocess for automated scene generation.
- **SSRF protection** — server-side request forgery guard, stricter CORS, NPC brain loop, gallery thumbnails.
- **Per-job MCP server filtering** — cron jobs can specify which MCP servers to use.
- **Telegram heartbeat alerts** — heartbeat alerts routed to Telegram forum topics.
- **Gen conditional MCP relay** — relay only starts when using CLI backends.

### Fixed

- **Config show** — resolved paths displayed correctly, secrets redacted in output.
- **Clippy and cargo-deny** — warnings and stale advisory ignores resolved.

## [0.3.5] - 2026-03-22

### Added

- **WorldGen pipeline (WG1–WG7)** — procedural world-building: blockout layout planning (`gen_plan_layout`, `gen_apply_blockout`), navmesh with A* pathfinding, hierarchical entity placement (hero/medium/decorative), screenshot evaluation loop, blockout editing with incremental regeneration, scene decomposition with semantic roles, depth map rendering, and styled 2D preview generation.
- **Gen gameplay runtime (P1–P5)** — NPC dialogue UI panel, teleport fade and collectible pickup effects, physics constraints, interaction triggers, and terrain runtime systems.
- **Gen AI infrastructure** — AI1 local 3D asset generation scaffolding, AI2 AI NPC intelligence with dialogue and behaviors.
- **Gen world inspector** — egui overlay panel with 3D viewport picking, WebSocket protocol for remote inspection, scene detection, transform streaming, entity focus. Native clients: SwiftUI (iOS/macOS), Compose (Android), GLB scene snapshot export.
- **Gen headless mode** — headless generation pipeline with experiment queue for CI/batch workflows. CLI relay routes MCP tool calls to an existing Bevy window.
- **Gen world forking** — `gen_fork_world` tool for world remix with attribution tracking.
- **Gen noclip mode** — N key toggles noclip, V key toggles first/third-person POV.
- **Gen physics** — avian3d 0.6 / bevy-tnua 0.30 physics integration with new physics tools.
- **Gen gameplay triggers** — PlaySoundAction in triggers, key collection in collectibles.
- **Gen multi-file worlds** — multi-file world generation with drift detection.
- **Gen mesh segmentation** — optional mesh segmentation on glTF loading (WG6.3).
- **Plugin system** — plugin CLI with `localgpt plugin enable/disable/list`, daemon-level plugin filtering.
- **Pluggable memory backends** — `sqlite`, `markdown`, and `none` backends selectable via config.
- **Post-compaction audit logging** — Merkle hash chain for tamper-evident audit trail after session compaction.
- **Encryption at rest** — encrypted sessions and config secrets, `localgpt encrypt` CLI commands.
- **Slack bridge** — Socket Mode integration for Slack workspaces.
- **Telegram forum topics** — support for Telegram forum/topic-based conversations.
- **Telegram reactions** — acknowledgment reactions on incoming user messages.
- **Session branching** — fork conversation sessions into parallel branches.
- **Self-repair and stuck recovery** — agent detects and recovers from stuck states automatically.
- **LLM-based query expansion** — memory search queries expanded via LLM for better recall.
- **Memory citation format** — search results include source citations.
- **Multimodal embeddings** — Gemini embedding provider with multimodal support.
- **Gemini embedding provider** — `gemini` as a new embedding backend.
- **Session transcript indexing** — past session content indexed for memory search.
- **Browser automation tool** — Chrome DevTools Protocol integration for web interaction.
- **Docker/Podman sandbox** — container-based sandbox backend alongside Seatbelt/Landlock.
- **Web UI settings panel** — config editing via `POST /api/config` and web UI.
- **Channels status API** — `/api/channels/status` endpoint and web UI panel.
- **`localgpt tool` CLI** — MCP server management from the command line.
- **Webhook signature verification** — HMAC-SHA256 verification for incoming webhooks.
- **Media processing cache** — file-hash-based cache for document/audio processing.
- **Image optimization** — automatic image resizing/optimization for vision models.
- **OpenRouter alias** — `openrouter/*` provider prefix for convenience.
- **Streaming abort preservation** — partial output preserved when streaming is aborted.
- **Post-compaction context injection** — AGENTS.md content injected after session compaction.
- **Document and audio tools** — `document_load` and `transcribe_audio` wired as agent tools.
- **Gemini CLI streaming** — gemini-cli tool extraction support in streaming UI.

### Changed

- **Legacy avatar system removed** — unified to Player + FreeFly camera modes.
- **gen_package_world removed** — skill directories are now the sole distribution unit.

### Fixed

- **Gen physics** — Tnua `initiate_action_feeding` called every frame (not just on jump), physics engine plugins registered correctly, SpatialQuery made optional in camera follow system.
- **Gen display** — player mesh hidden in first-person mode, all keyboard controls shown in startup help, 4 P0 creator workflow blockers resolved.
- **Gen stability** — wgpu surface crash on Wayland avoided, audio buffer underruns fixed, MCP relay and GPU lock hardened, CLI backend MCP tool calls routed to existing Bevy window.
- **Windows** — HANDLE type casting and BOOL API mismatch fixed for windows-sys 0.59, all compiler warnings resolved.
- **CLI** — short flags removed from `tool add` to avoid clap conflict.

## [0.3.4] - 2026-03-15

### Added

- **3D World Templates** — website section for browsable world templates.

### Fixed

- **Gen ECS** — resolved Bevy ECS query conflict B0001 in interaction systems.

## [0.3.3] - 2026-03-14

### Added

- **Gen P1–P5 MCP tool specs** — NPC dialogue, interaction triggers, terrain, collectibles, portals, and physics constraint tools.
- **Gen click triggers, portals, and sky lighting** — click-based interaction triggers, portal visuals, and sky lighting system.
- **Gen 3D UI enhancements** — improved interaction effects with Apple SceneKit animation fixes.
- **iPad/RealityKit** — RealityKit world generation with MCP tools on iPad, with macOS conditional compilation.
- **Strict CORS** — enforced strict CORS origins for the HTTP server.
- **Session management enhancements** — previews and history playback in the CLI.

### Changed

- **Physics made optional** — avian3d physics behind a feature gate for lighter builds.
- **Interaction params** — replaced string-typed interaction parameters with enums and added terrain features.

### Fixed

- **Gen NPC idle** — avoided query conflict in npc idle system.
- **Core clippy** — addressed clippy warnings across codebase.
- **iPad** — Swift warnings for RealityKit resolved, macOS conditional compilation added.

## [0.3.2] - 2026-03-08

### Added

- **Gen MCP server** — MCP server mode for external CLI backends with core tools, memory-only mode with write tools, and Ctrl+C handling.
- **Gen new primitives** — `pyramid`, `tetrahedron`, `icosahedron`, and `wedge` parametric shapes.
- **Gen HTML export** — export worlds as interactive browser-based experiences with Three.js viewer.
- **Gen avatar movement and camera control** — WASD/arrow key movement, mouse look, first-person/third-person camera modes.
- **CLI TUI slash commands and line editing** — `/help`, `/clear`, `/exit`, `/model`, `/session` commands with readline-style editing (Ctrl+A/E, arrow keys, history).
- **Gen streaming chat** — real-time tool call display and streaming responses in Gen mode for better visibility into scene building.
- **Gen batch entity operations** — `gen_spawn_entities` tool for efficient multi-entity creation in a single call.
- **Gen on-demand export** — `gen_export_world` tool with mesh asset localization for portable scene exports.
- **Gen human-readable filenames** — export filenames now use `YYYY-MM-DD_HH-MM-SS` format instead of timestamps.

### Changed

- **Gen mode architecture** — delegated to `localgpt-gen` binary via subprocess for cleaner separation.
- **Gen glTF export format** — switched to JSON format with version compatibility for better interoperability.

### Fixed

- **Core provider error messages** — API errors now show actual provider name instead of generic label for easier debugging.
- **Agent streaming** — correct tool message ordering in streaming path. ([#88](https://github.com/localgpt-app/localgpt/pull/88))
- **Gen compiler warnings** — silenced warnings in plugin.rs.

### Contributors

Thanks to **[@itripn](https://github.com/itripn)** (Ron Forrester) for fixing tool message ordering in the streaming path!

## [0.3.1] - 2026-03-03

### Added

- **Gen undo/redo system** — full undo/redo support with stable entity IDs, LLM tools (`gen_undo`, `gen_redo`), and persistence via `history.jsonl`. Covers entities, lights, behaviors, camera, and environment.
- **Gen audio undo/redo** — audio emitter commands now support full undo/redo with `gen_audio_emitter` and `gen_modify_audio` operations reversible.
- **Gen behavior system** — declarative entity animations: `orbit`, `spin`, `bob`, `look_at`, `pulse`, `path_follow`, `bounce`. Behaviors stack and persist through save/load.
- **Gen world save/load** — complete worlds serialized as skills (`SKILL.md` + `world.ron`). Includes `gen_save_world`, `gen_load_world`, and `gen_clear_scene` tools.
- **Gen avatar and tours** — avatar and tours sections in `world.ron` for user presence and guided waypoint sequences with descriptions and movement modes.
- **Gen parametric shapes** — unified world data model with `shape` field on entities. Supported: `box`, `sphere`, `cylinder`, `capsule`, `plane`, `torus`.
- **Gen material properties** — full PBR material support: `alpha_mode`, `unlit`, `double_sided`, `reflectance`, `emissive`. Exposed in spawn and modify tools.
- **Gen light properties** — `range`, `outer_angle`, `inner_angle` for spot lights; `direction` for directional/spot lights. All persisted and exposed in `entity_info`.
- **Gen entity info enrichment** — `entity_info` now includes shape type, emissive, light data (direction, range, angles), audio emitter type, and behavior info.
- **Gen glTF tracking** — source path tracked through save/load cycle for asset provenance.
- **Document loaders** — new module for loading documents (PDF, DOCX, etc.) for RAG workflows.
- **Audio transcription** — new module for transcribing audio files via Whisper-compatible APIs.
- **TTS module** — text-to-speech integration for voice output.
- **MMR re-ranking** — Maximal Marginal Relevance re-ranking for diverse memory search results.
- **CLI completion** — shell completion generation for bash, zsh, fish via `localgpt completion`.
- **CLI cron command** — manage cron jobs from CLI (`localgpt cron list/add/remove`).
- **CLI hooks command** — manage lifecycle hooks from CLI.
- **SpacetimeDB multiplayer** — web app for multiplayer 3D world collaboration.
- **Mobile workspace editor** — iOS/Android UI for editing workspace files with security hardening.

### Changed

- **Mobile apps restructured** — `apps/ios` renamed to `apps/apple` for multi-platform support (iOS + macOS).
- **OAuth providers removed** — all OAuth provider implementations removed for simplified authentication.

### Fixed

- **Gen visibility persistence** — visibility state now persists correctly through save/load and undo snapshots.
- **Gen camera FOV** — saves actual camera FOV instead of hardcoded 45 degrees.
- **Gen light saving** — light components save on any entity type, not just `GenEntityType::Light`.
- **Gen loop detection** — raised threshold and fixed command channel race condition.
- **Gen world load** — undo stack cleared when loading world without saved history.
- **Codex CLI provider** — updated for new CLI interface.

## [0.3.0] - 2026-02-27

A major release bringing the agent platform to production readiness with MCP tool integration, OpenAI-compatible API, cron scheduling, security hardening, mobile apps, and multi-agent orchestration.

### Added

- **MCP client support** — connect to external MCP tool servers via stdio or HTTP/SSE transports. Tools are auto-discovered and namespaced as `mcp_{server}_{tool}`. Configure in `[mcp]` config section.
- **OpenAI-compatible HTTP API** — `/v1/chat/completions` (streaming + non-streaming) and `/v1/models` endpoints. Enables integration with Cursor, Continue, Open WebUI, and the Python `openai` library.
- **Cron job scheduling** — run prompts on cron expressions (`0 */6 * * *`) or simple intervals (`every 30m`). Each job gets a fresh agent session with overlap prevention and configurable timeout.
- **Per-IP rate limiting** — token bucket rate limiter on all API routes. Configurable `requests_per_minute` and `burst` in `[server.rate_limit]`.
- **Oversized payload guard** — `RequestBodyLimitLayer` prevents OOM from large POST bodies (default: 10MB, configurable via `server.max_request_body`).
- **Configuration hot-reload** — daemon watches `config.toml` for changes and propagates updates to running services without restart. Also responds to SIGHUP on Unix.
- **Session pruning** — auto-cleanup of old session files at daemon startup and hourly. Configurable `session_max_age` (default: 30 days) and `session_max_count` (default: 500).
- **`localgpt doctor` command** — diagnostics that validate config, check provider reachability, test memory database, verify MCP connections, and report disk space. Supports `--fix` and `--json` flags.
- **Multi-agent orchestration** with `spawn_agent` tool for hierarchical delegation to specialist subagents.
- **OpenAI-compatible provider** for third-party APIs (OpenRouter, DeepSeek, Groq, vLLM, LiteLLM).
- **Multi-provider failover** with automatic retry across configured fallback models.
- **Lifecycle hook system** — `beforeToolCall`, `onMessage`, `onSessionStart` extensibility points.
- **Stuck loop detection** — prevents infinite tool-call loops by detecting repeated identical calls (configurable `max_tool_repeats`).
- **Bearer token authentication** for all HTTP API routes via `server.auth_token`.
- **Session file permissions** hardened to `0o600`.
- **Codex CLI provider** integration (`codex/*` models).
- **Apple Foundation Models** integration for on-device AI on iOS.
- **iOS app** with SwiftUI, MVVM architecture, and UniFFI bindings.
- **Android app** initial project structure.
- **Profile isolation** via `-p/--profile` CLI option for complete XDG path separation.
- **Hybrid web search** with configurable providers (`searxng`, `brave`, `tavily`, `perplexity`) and native-search passthrough.
- **xAI provider support** (`xai/*`, `grok-*`) with native `web_search` tool passthrough.
- **Vertex AI provider** — access Claude and Gemini models via Google Cloud with service account authentication (`vertex/*` models).
- **Gemini API key provider** — simple `GEMINI_API_KEY` authentication without OAuth (`gemini/*` models).
- **Bridge health monitoring** — automatic health status tracking (healthy/degraded/unhealthy) for all connected bridges.
- **CLI bridge** (`localgpt-bridge-cli`) — interactive terminal that connects to a running daemon via bridge IPC socket.
- **Skill routing rules** — `useWhen` and `dontUseWhen` conditions for context-aware skill activation.
- **Temporal decay for memory search** — optional scoring penalty for older memories (`temporal_decay_lambda` config).
- **LLM reasoning text preservation** — thinking/reasoning content emitted alongside tool calls is now preserved in responses.

### Changed

- **Actor-based agent execution** with `Arc<MemoryManager>` for improved thread safety.
- **`web_fetch` extraction upgraded** to use the `readability` crate with fallback text sanitization.
- **BridgeManager moved** from core to server crate for cleaner dependency graph.
- **Model routing updated** to support Claude 4.6 models.
- Replaced unsafe string byte-slicing with `floor_char_boundary` to prevent UTF-8 panics.
- Config templates expanded with `providers.xai`, `[tools.web_search]`, `[cron]`, and `[mcp]` examples.

### Fixed

- Mobile init EPERM by passing Config to MemoryManager.
- iOS XCFramework library identifiers, actor isolation, and C++ linking.
- Silent `NO_REPLY` tokens filtered from user-facing chat responses.
- Daemon foreground mode logging level.

### Contributors

Thanks to all contributors who helped shape this release! Special thanks to **[@jcorbin](https://github.com/jcorbin)** for generalizing daemon process handles, improving heartbeat reliability, incremental session saves, provider tooling improvements, and web search summaries; **[@TranscriptionFactory](https://github.com/TranscriptionFactory)** for tool filter infrastructure.

## [0.2.0] - 2026-02-14

A milestone release introducing LocalGPT Gen for 3D scene generation, XDG Base Directory compliance, Docker Compose support, and workspace restructuring.

### Added

- **LocalGPT Gen** — a new `localgpt-gen` subcrate for AI-driven 3D scene generation (Phase 1+2). ([55aa127](https://github.com/localgpt-app/localgpt/commit/55aa127))
- **Secure Docker Compose setup** for running LocalGPT in containers. ([#2](https://github.com/localgpt-app/localgpt/pull/2))
- **XDG Base Directory layout** for all paths, following platform conventions on Linux, macOS, and Windows. ([#18](https://github.com/localgpt-app/localgpt/issues/18))
- **Local server config guidance** for OpenAI-compatible server setups. ([#25](https://github.com/localgpt-app/localgpt/pull/25))
- Security section added to README covering sandbox, signed policy, and injection defenses.

### Changed

- Extracted `localgpt-gen` into its own workspace member and bumped to v0.2.0.
- Replaced OpenClaw auto-migration with a detection notice (no longer silently migrates config).
- Configured cargo-release for joint crates.io publishing.

### Fixed

- Added glibc compatibility shim for `ort-sys` on glibc < 2.38 (fixes builds on older Linux distros).

### Contributors

Thanks to **[@ttulttul](https://github.com/ttulttul)** (Ken Simpson) for the secure Docker Compose setup, and **[@cnaples79](https://github.com/cnaples79)** (Chase Naples) for documenting local server configuration!

## [0.1.3] - 2026-02-12

A major release focused on security hardening, new provider support, and the Telegram bot interface.

### Added

- **Telegram bot interface** with one-time pairing auth, slash commands, streaming responses with debounced edits, and full tool support. Runs as a background task inside the daemon. ([#15](https://github.com/localgpt-app/localgpt/pull/15))
- **Telegram HTML rendering** for agent responses with markdown-to-HTML conversion. ([#16](https://github.com/localgpt-app/localgpt/pull/16))
- **GLM (Z.AI) provider** support, adding Z.AI's GLM models as a new LLM backend. ([#21](https://github.com/localgpt-app/localgpt/pull/21))
- **Security policy module** with HMAC signing and tamper-detecting audit chain.
- **Kernel-enforced shell sandbox** for LLM-issued commands using macOS Seatbelt and Linux Landlock/seccomp.
- **Prompt injection defenses** with per-turn injection, suspicious-content warnings surfaced to users, and configurable strict policy mode.
- **Windows build support** by gating Unix-only sandbox and nix APIs behind `cfg(unix)`.

### Changed

- Renamed `localgpt security` CLI subcommand to `localgpt md`.
- Updated `LocalGPT.md` init template to match standing-instructions framing.
- Upgraded all dependencies to latest versions.

### Fixed

- Security block incorrectly sent as a prompt to Claude CLI instead of as a user message.
- Clippy warnings for Rust 1.93.
- Landlock/seccompiler API usage updated for latest crate versions.

### Contributors

Thanks to **[@haraldh](https://github.com/haraldh)** for building the Telegram bot interface and HTML rendering, and **[@austingreisman](https://github.com/austingreisman)** for adding GLM (Z.AI) provider support!

## [0.1.2] - 2026-02-09

This release enables tool calling for Ollama and OpenAI-compatible providers, and improves memory search quality.

### Added

- **Ollama tool calling support**, allowing Ollama models to execute agent tools. ([#14](https://github.com/localgpt-app/localgpt/pull/14))
- **Desktop feature flag** for headless builds (compile without GUI dependencies).
- GitHub Actions CI workflow with license audit via `cargo-deny`.

### Fixed

- **OpenAI provider tools** were silently dropped during streaming — the default `chat_stream` fallback now forwards tools and handles `ToolCalls` responses correctly. ([#11](https://github.com/localgpt-app/localgpt/pull/11))
- **Memory search** improved with token AND matching and rank-based scoring for more relevant results. ([#10](https://github.com/localgpt-app/localgpt/pull/10))
- Linux desktop builds now include x11 and Wayland features.

### Contributors

Thanks to **[@JarvisDeLaAri](https://github.com/JarvisDeLaAri)** for enabling Ollama tool calling, and **[@Ax73](https://github.com/Ax73)** for fixing OpenAI provider tool support!

## [0.1.1] - 2026-02-07

Introduces the desktop GUI, GGUF embedding support, and workspace concurrency safety.

### Added

- **Desktop GUI** built with egui, providing a native app experience.
- **GGUF embedding support** via llama.cpp for fully local semantic search.
- **Streaming tool details and slash commands** in the egui and web UIs.
- **Concurrency protections** for workspace file access.

### Fixed

- UTF-8 boundary panics in memory search snippets resolved; indexing simplified.

## [0.1.0] - 2026-02-04

Initial release of LocalGPT — a local-only AI assistant with persistent markdown-based memory.

### Added

- **Interactive CLI chat** with streaming responses and tool execution.
- **Multi-provider LLM support**: Anthropic, OpenAI, Ollama, and Claude CLI.
- **Markdown-based memory system** with `MEMORY.md`, daily logs, and `HEARTBEAT.md`.
- **Semantic search** using SQLite FTS5 and local embeddings via fastembed.
- **Autonomous heartbeat** runner for background task execution on configurable intervals.
- **HTTP/WebSocket API** with REST endpoints and real-time chat.
- **Embedded Web UI** for browser-based interaction.
- **OpenClaw compatibility** for workspace files, session format, and skills system.
- **Agent tools**: bash, read_file, write_file, edit_file, memory_search, memory_get, web_fetch.
- **Session management** with persistence, compaction, search, and export.
- **Image attachment support** for multimodal LLMs.
- **Tool approval mode** for dangerous operations.
- **Zero-config startup** defaulting to `claude-cli/opus`.
- **Auto-migration** from OpenClaw config if present.

[Unreleased]: https://github.com/localgpt-app/localgpt/compare/v0.7.0...HEAD
[0.7.0]: https://github.com/localgpt-app/localgpt/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/localgpt-app/localgpt/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/localgpt-app/localgpt/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/localgpt-app/localgpt/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/localgpt-app/localgpt/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/localgpt-app/localgpt/compare/v0.3.6...v0.4.0
[0.3.6]: https://github.com/localgpt-app/localgpt/compare/v0.3.5...v0.3.6
[0.3.5]: https://github.com/localgpt-app/localgpt/compare/v0.3.4...v0.3.5
[0.3.4]: https://github.com/localgpt-app/localgpt/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/localgpt-app/localgpt/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/localgpt-app/localgpt/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/localgpt-app/localgpt/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/localgpt-app/localgpt/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/localgpt-app/localgpt/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/localgpt-app/localgpt/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/localgpt-app/localgpt/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/localgpt-app/localgpt/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/localgpt-app/localgpt/releases/tag/v0.1.0
