/**
 * session-client.js — browser client for LocalGPT collaborative sessions.
 *
 * Joins a hosted Gen session over WebSocket (spec:
 * docs/rfcs/multiplayer/collaborative-world-engine-architecture.md):
 * receives the world, applies committed ops live, shows peers as avatars,
 * and sends presence, chat and prompts.
 *
 * Served next to the join page (at /session-client.js by a host, at
 * /r/<code>/session-client.js by a relay), with world-viewer.js beside it;
 * the page's importmap provides "three". Every import is relative, so the
 * page loads wherever it is served.
 */

import * as THREE from 'three';
import { createWorldViewer } from './world-viewer.js';

const AVATAR_COLORS = [0x5b8dd9, 0xd95f5f, 0x5fd98a, 0xd9b45f, 0xa55fd9, 0x5fd1d9, 0xd95fa1, 0x8ed95f];

function el(id) { return document.getElementById(id); }

function escapeText(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
}

function makeLabel(text) {
  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext('2d');
  const font = '24px system-ui, sans-serif';
  ctx.font = font;
  const w = Math.ceil(ctx.measureText(text).width) + 24;
  canvas.width = w; canvas.height = 40;
  ctx.font = font;
  ctx.fillStyle = 'rgba(0,0,0,0.55)';
  ctx.beginPath(); ctx.roundRect(0, 0, w, 40, 8); ctx.fill();
  ctx.fillStyle = '#fff';
  ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
  ctx.fillText(text, w / 2, 21);
  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  const sprite = new THREE.Sprite(new THREE.SpriteMaterial({ map: tex, depthTest: false }));
  sprite.scale.set(w / 160, 0.25, 1);
  return sprite;
}

function makeAvatar(peer) {
  const group = new THREE.Group();
  const color = AVATAR_COLORS[Number(peer.id) % AVATAR_COLORS.length];
  const body = new THREE.Mesh(
    new THREE.CapsuleGeometry(0.3, 0.9, 4, 12),
    new THREE.MeshStandardMaterial({ color, roughness: 0.6 })
  );
  body.position.y = 0.75;
  body.castShadow = true;
  const label = makeLabel(peer.name || `guest-${peer.id}`);
  label.position.y = 1.65;
  group.add(body, label);
  return group;
}

export function startSessionClient() {
  const joinOverlay = el('join-overlay');
  const nameInput = el('name-input');
  const joinBtn = el('join-btn');
  const joinError = el('join-error');
  const hudSession = el('hud-session');
  const hudPeers = el('hud-peers');
  const statusEl = el('status');
  const chatLog = el('chat-log');
  const chatInput = el('chat-input');
  const promptInput = el('prompt-input');

  nameInput.value = localStorage.getItem('localgpt.session.name') || '';

  // Token rides the URL fragment, which is never sent in the HTTP request.
  const token = new URLSearchParams(location.hash.slice(1)).get('t') || '';

  let ws = null;
  let viewer = null;
  let myPeerId = null;
  let revision = 0;
  const peers = new Map(); // peerId -> { info, avatar, target }
  let statusTimer = null;
  // What the status line shows: '' (nothing, or anything a file may
  // replace), 'file', or 'held' (a disconnect, a rejected edit), which a
  // file's line never replaces while it shows.
  let statusKind = '';
  // The socket closed: nothing more is fetched or said about files.
  let closed = false;

  function say(text, sticky = false, kind = '') {
    // Once disconnected, the line keeps saying so: a click or a prompt
    // after the close does not replace it.
    if (closed && statusKind === 'held' && kind !== 'held') return;
    statusEl.textContent = text;
    statusEl.style.display = text ? '' : 'none';
    statusKind = text ? kind : '';
    if (statusTimer) clearTimeout(statusTimer);
    if (text && !sticky) {
      statusTimer = setTimeout(() => {
        statusEl.style.display = 'none';
        statusKind = '';
      }, 5000);
    }
  }

  function sayAboutFile(text) {
    if (closed || statusKind === 'held') return;
    say(text, false, 'file');
  }

  function addChatLine(name, text, kind) {
    const div = document.createElement('div');
    div.className = `chat-line chat-${kind}`;
    div.innerHTML = `<b>${escapeText(name)}</b> ${escapeText(text)}`;
    chatLog.appendChild(div);
    chatLog.scrollTop = chatLog.scrollHeight;
  }

  function updatePeerList() {
    const names = [...peers.values()].map((p) => escapeText(p.info.name));
    hudPeers.textContent = names.length ? `With: ${names.join(', ')}` : '';
  }

  function send(msg) {
    if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
  }

  // ---- Mesh files: fetched over this socket by digest, drawn from blobs ----
  //
  // A host whose welcome carries an `asset_base` sends the mesh files its
  // document names (`fetch_asset` → `asset_chunk`s). The viewer loads
  // `asset_base + mesh_asset.path`; the base names no network location, and
  // three's loading manager maps such a URL to the file's blob once it has
  // arrived, else to an empty one that fails, so the viewer keeps its
  // wireframe box and nothing is fetched from anywhere else.
  //
  // Each ask has its own number (`req`), echoed on every answer to it, so an
  // answer to an ask this page dropped never ends a later one. Each chunk
  // taken is acknowledged (`asset_ack`): the host sends only a few chunks
  // past the last acknowledgement, and never more than its own queues hold.
  // A host says an ask still waits (`asset_queued`) every so often until its
  // first chunk goes. The fetches the host answered end when no chunk and
  // no note came for any of them in two minutes, one never answered ends
  // after ten, and each is cancelled at the host (`asset_cancel`), as is one
  // whose chunk is refused. There is no limit in all: a slow link is slow.
  // Acknowledgements and cancels carry the ask's number too. A file
  // refused, given up on or ended is forgotten: a later spawn naming it, or
  // a patch setting an entity's file to it, asks again; nothing else does
  // (a recolour keeps the file). Once the socket closes, nothing more is
  // asked or said.
  //
  // The bytes are checked against the digest with `crypto.subtle` where the
  // page has it (localhost, https, the relay's page). On plain http over a
  // network it has none, and the file is drawn after its chunks arrived in
  // order and add up to `total`, unhashed: there the page, this script and
  // three.js come from the host over the same unauthenticated channel as
  // the bytes, so whoever could swap the bytes could swap the check too.
  // The host hashes each file before it sends it.
  const FILE_FETCHES = 2;
  const FILE_RETRIES = 3;
  const FILE_RETRY_MS = 1000;
  // With no chunk and no note for any file on its way, the answered fetches
  // end after two minutes: longer than the host's 90 s, so the host's clock
  // runs out first (its word can wait behind a frame being written, and on
  // a very slow link this page ends first; the file is dropped either way).
  // Both files come over one socket, so one's chunks
  // keep the other alive. An ask never answered at all ends after ten.
  const FILE_IDLE_MS = 120 * 1000;
  const FILE_UNANSWERED_MS = 10 * 60 * 1000;
  const FILE_MAX_BYTES = 64 * 1024 * 1024;
  const files = {
    base: null,
    seen: new Set(), // wanted, on its way, or drawn
    waiting: [],
    out: new Map(), // digest -> { req, total, parts: [], got, asked, answered }
    life: null, // the last chunk or note for any file on its way
    nextReq: 0,
    busy: new Map(), // digest -> retries so far
    urls: new Map(), // base + '<digest>.glb' -> blob URL
  };
  THREE.DefaultLoadingManager.setURLModifier((url) => {
    if (!files.base || !url.startsWith(files.base)) return url;
    return files.urls.get(url) || 'data:application/octet-stream;base64,';
  });

  function servedDigest(mesh) {
    const d = mesh && mesh.sha256;
    return typeof d === 'string' && /^[0-9a-f]{64}$/.test(d) && mesh.path === `${d}.glb` ? d : null;
  }

  function wantFile(mesh) {
    const d = servedDigest(mesh);
    if (!files.base || !d || files.seen.has(d)) return;
    files.seen.add(d);
    files.waiting.push(d);
  }

  // Only what a batch names afresh, read before it is applied: an entity
  // spawned with a file, or a patch setting an entity's file to another
  // than it has (a recolour keeps the file).
  function wantFilesOfOps(ops) {
    for (const op of ops || []) {
      const [variant, body] = Object.entries(op)[0] || [];
      if (variant === 'SpawnEntity') wantFile(body.entity.mesh_asset);
      else if (variant === 'ModifyEntity') {
        const had = viewer?.entitiesById.get(String(body.id))?.def.mesh_asset;
        const mesh = body.patch.mesh_asset;
        if (servedDigest(mesh) !== servedDigest(had)) wantFile(mesh);
      } else if (variant === 'Batch') wantFilesOfOps(body.ops);
    }
    pumpFiles();
  }

  // A whole world (a welcome or a snapshot) spawns every entity afresh.
  function wantFilesOfWorld(world) {
    for (const e of world.entities || []) wantFile(e.mesh_asset);
    pumpFiles();
  }

  function pumpFiles() {
    if (closed) return;
    while (files.out.size < FILE_FETCHES && files.waiting.length) {
      const d = files.waiting.shift();
      const req = (files.nextReq = (files.nextReq + 1) >>> 0);
      files.out.set(d, { req, total: null, parts: [], got: 0, asked: Date.now(), answered: false });
      send({ type: 'fetch_asset', sha256: d, req });
    }
  }

  // The ask on its way for `d` that an answer numbered `req` is for.
  function asked(d, req) {
    const f = files.out.get(d);
    return f && f.req === req ? f : null;
  }

  // A file that will not be drawn: said on the page, and forgotten. One
  // still on its way is cancelled at the host, which frees its place.
  function dropFile(d, why) {
    const out = files.out.get(d);
    if (out) send({ type: 'asset_cancel', sha256: d, req: out.req });
    files.out.delete(d);
    files.seen.delete(d);
    files.busy.delete(d);
    console.warn(`session file ${d} not drawn: ${why}`);
    sayAboutFile('A mesh file from the host could not be used; its placeholder stays');
    pumpFiles();
  }

  function fileQueued(msg) {
    const f = asked(msg.sha256, msg.req);
    if (!f) return;
    f.answered = true;
    files.life = Date.now();
  }

  async function fileChunk(msg) {
    const d = msg.sha256;
    const f = asked(d, msg.req);
    if (!f) return;
    // Decoded first: a chunk that is not base64 is no sign of life, as in Gen.
    let bytes;
    try {
      bytes = Uint8Array.from(atob(msg.data), (c) => c.charCodeAt(0));
    } catch {
      return dropFile(d, 'a chunk is not base64');
    }
    f.answered = true;
    files.life = Date.now();
    if (f.total === null) {
      if (msg.total > FILE_MAX_BYTES) return dropFile(d, 'over the size limit');
      f.total = msg.total;
    }
    if (msg.total !== f.total) return dropFile(d, 'its chunks disagree on its size');
    if (msg.offset !== f.got) return dropFile(d, 'a chunk arrived out of order');
    if (f.got + bytes.length > f.total) return dropFile(d, 'more bytes than it said');
    f.parts.push(bytes);
    f.got += bytes.length;
    send({ type: 'asset_ack', sha256: d, req: f.req, received: f.got });
    if (f.got < f.total) return;
    // The last acknowledgement freed the host's place: nothing to cancel.
    files.out.delete(d);
    let url;
    try {
      const blob = new Blob(f.parts, { type: 'model/gltf-binary' });
      if (globalThis.crypto && crypto.subtle) {
        const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer()));
        const hex = Array.from(hash, (b) => b.toString(16).padStart(2, '0')).join('');
        if (hex !== d) return dropFile(d, `its bytes hash to ${hex}`);
      }
      if (closed) return;
      url = URL.createObjectURL(blob);
    } catch (e) {
      // Out of memory, say: forgotten, and the place refilled.
      return dropFile(d, `it could not be kept (${e})`);
    }
    files.urls.set(`${files.base}${d}.glb`, url);
    redrawFile(d);
    pumpFiles();
  }

  function fileUnavailable(msg) {
    const d = msg.sha256;
    // About nothing this page is fetching, an earlier ask of it, or a name
    // it never sent: not the host's word on any file here.
    if (!asked(d, msg.req)) return;
    files.out.delete(d);
    const tries = files.busy.get(d) || 0;
    if (msg.retry && tries < FILE_RETRIES) {
      files.busy.set(d, tries + 1);
      setTimeout(() => {
        if (files.seen.has(d) && !files.out.has(d)) files.waiting.unshift(d);
        pumpFiles();
      }, FILE_RETRY_MS);
      pumpFiles();
      return;
    }
    dropFile(d, `the host did not send it (${msg.reason})`);
  }

  const fileSweep = setInterval(() => {
    if (closed) return;
    const now = Date.now();
    const idle = files.life !== null && now - files.life >= FILE_IDLE_MS;
    for (const [d, f] of [...files.out]) {
      if (!f.answered) {
        if (now - f.asked >= FILE_UNANSWERED_MS) dropFile(d, 'the host never answered');
      } else if (idle) {
        dropFile(d, 'nothing arrived for two minutes');
      }
    }
  }, 5000);

  // The socket closed: nothing on its way is waited for, nothing more is
  // asked for, and the status line keeps what the close said.
  function closeFiles() {
    closed = true;
    clearInterval(fileSweep);
    files.out.clear();
    files.waiting.length = 0;
  }

  // Each entity naming the file loads it again: a local patch re-setting its
  // own `mesh_asset`, which makes the viewer rebuild it. It changes no
  // document state here (the revision and edits are this script's). The
  // rebuild makes a new record, so a selection or a drag on the old one
  // moves to it.
  function redrawFile(d) {
    if (!viewer) return;
    const ops = [];
    for (const rec of viewer.entitiesById.values()) {
      if (servedDigest(rec.def.mesh_asset) === d) {
        ops.push({ ModifyEntity: { id: rec.def.id, patch: { mesh_asset: rec.def.mesh_asset } } });
      }
    }
    if (!ops.length) return;
    viewer.applyOps(ops);
    const fresh = (rec) => rec && viewer.entitiesById.get(String(rec.def.id));
    // The new record is built from the committed transform; a drag (or a
    // change not yet echoed) lives on the old object, so it is carried
    // over, and a release without another move submits where it was left.
    const carry = (from, to) => {
      to.object.position.copy(from.object.position);
      to.object.quaternion.copy(from.object.quaternion);
      to.object.scale.copy(from.object.scale);
    };
    const selected = fresh(edit.selected);
    if (selected && selected !== edit.selected) {
      carry(edit.selected, selected);
      edit.selected = selected;
      edit.helper?.setFromObject(selected.object);
    }
    const dragged = edit.drag && fresh(edit.drag.rec);
    if (dragged && dragged !== edit.drag.rec) {
      if (dragged !== selected) carry(edit.drag.rec, dragged);
      edit.drag.rec = dragged;
    }
  }

  // ---- Direct editing (editor role): select, drag, rotate, scale, delete ----
  const edit = {
    role: 'guest',
    selected: null, // a viewer record
    helper: null,
    drag: null,
    clientSeq: 0,
  };
  const raycaster = new THREE.Raycaster();
  const pointerNdc = new THREE.Vector2();

  function isTyping() {
    return /^(INPUT|TEXTAREA)$/.test(document.activeElement?.tagName || '');
  }

  function recordObjects() {
    const set = new Set();
    if (!viewer) return set;
    for (const rec of viewer.entities.values()) set.add(rec.object);
    return set;
  }

  function recordAt(clientX, clientY) {
    if (!viewer) return null;
    const rect = viewer.renderer.domElement.getBoundingClientRect();
    pointerNdc.set(
      ((clientX - rect.left) / rect.width) * 2 - 1,
      -((clientY - rect.top) / rect.height) * 2 + 1
    );
    raycaster.setFromCamera(pointerNdc, viewer.camera);
    const roots = [...viewer.entities.values()].map((r) => r.object);
    const hits = raycaster.intersectObjects(roots, true);
    if (!hits.length) return null;
    let obj = hits[0].object;
    while (obj) {
      for (const rec of viewer.entities.values()) {
        if (rec.object === obj) return rec;
      }
      obj = obj.parent;
    }
    return null;
  }

  function clearSelection() {
    edit.selected = null;
    if (edit.helper) {
      viewer.scene.remove(edit.helper);
      edit.helper.dispose?.();
      edit.helper = null;
    }
  }

  function select(rec) {
    clearSelection();
    edit.selected = rec;
    edit.helper = new THREE.BoxHelper(rec.object, 0xffcc44);
    viewer.scene.add(edit.helper);
    say(`Selected ${rec.def.name} — drag to move, Q/E rotate, +/- scale, Del delete`);
  }

  function submitOps(ops) {
    // No expected_revision: the authority's order decides (last write wins
    // per field), so rapid successive edits can't reject each other.
    send({
      type: 'submit',
      client_seq: ++edit.clientSeq,
      ops,
    });
  }

  function submitTransform(rec) {
    const o = rec.object;
    const deg = (r) => (r * 180) / Math.PI;
    submitOps([
      {
        ModifyEntity: {
          id: rec.def.id,
          patch: {
            transform: {
              position: [o.position.x, o.position.y, o.position.z],
              rotation_degrees: [deg(o.rotation.x), deg(o.rotation.y), deg(o.rotation.z)],
              scale: [o.scale.x, o.scale.y, o.scale.z],
              visible: o.visible,
            },
          },
        },
      },
    ]);
  }

  function onPointerDown(e) {
    if (edit.role !== 'editor' || !viewer || e.button !== 0 || isTyping()) return;
    const rec = recordAt(e.clientX, e.clientY);
    if (!rec) {
      clearSelection();
      return;
    }
    select(rec);
    // Move on the horizontal plane through the grab point.
    const rect = viewer.renderer.domElement.getBoundingClientRect();
    pointerNdc.set(
      ((e.clientX - rect.left) / rect.width) * 2 - 1,
      -((e.clientY - rect.top) / rect.height) * 2 + 1
    );
    raycaster.setFromCamera(pointerNdc, viewer.camera);
    const grab = new THREE.Vector3();
    const world = rec.object.getWorldPosition(new THREE.Vector3());
    const plane = new THREE.Plane(new THREE.Vector3(0, 1, 0), -world.y);
    if (!raycaster.ray.intersectPlane(plane, grab)) return;
    edit.drag = {
      rec,
      plane,
      offset: grab.sub(world),
      moved: false,
    };
    viewer.controls.enabled = false;
    viewer.renderer.domElement.setPointerCapture?.(e.pointerId);
  }

  function onPointerMove(e) {
    if (!edit.drag || !viewer) return;
    const rect = viewer.renderer.domElement.getBoundingClientRect();
    pointerNdc.set(
      ((e.clientX - rect.left) / rect.width) * 2 - 1,
      -((e.clientY - rect.top) / rect.height) * 2 + 1
    );
    raycaster.setFromCamera(pointerNdc, viewer.camera);
    const point = new THREE.Vector3();
    if (!raycaster.ray.intersectPlane(edit.drag.plane, point)) return;
    const target = point.sub(edit.drag.offset);
    // Convert world → the record's parent space (its transform is local).
    const parent = edit.drag.rec.object.parent;
    if (parent && parent !== viewer.scene) parent.worldToLocal(target);
    edit.drag.rec.object.position.copy(target);
    edit.drag.moved = true;
  }

  function onPointerUp() {
    if (!edit.drag) return;
    const { rec, moved } = edit.drag;
    edit.drag = null;
    if (viewer) viewer.controls.enabled = true;
    if (moved) submitTransform(rec);
  }

  function onEditKey(e) {
    if (edit.role !== 'editor' || !edit.selected || isTyping()) return;
    const rec = edit.selected;
    const step = THREE.MathUtils.degToRad(15);
    switch (e.code) {
      case 'KeyQ':
        rec.object.rotateY(step);
        submitTransform(rec);
        e.preventDefault();
        break;
      case 'KeyE':
        rec.object.rotateY(-step);
        submitTransform(rec);
        e.preventDefault();
        break;
      case 'Equal':
      case 'NumpadAdd':
        rec.object.scale.multiplyScalar(1.1).clampScalar(0.05, 100);
        submitTransform(rec);
        e.preventDefault();
        break;
      case 'Minus':
      case 'NumpadSubtract':
        rec.object.scale.multiplyScalar(1 / 1.1).clampScalar(0.05, 100);
        submitTransform(rec);
        e.preventDefault();
        break;
      case 'Delete':
      case 'Backspace':
        submitOps([{ DeleteEntity: { id: rec.def.id } }]);
        clearSelection();
        e.preventDefault();
        break;
      case 'Escape':
        clearSelection();
        break;
      default:
        break;
    }
  }

  function setupEditing() {
    const canvas = viewer.renderer.domElement;
    canvas.style.cursor = 'crosshair';
    canvas.addEventListener('pointerdown', onPointerDown);
    canvas.addEventListener('pointermove', onPointerMove);
    canvas.addEventListener('pointerup', onPointerUp);
    canvas.addEventListener('pointercancel', onPointerUp);
    document.addEventListener('keydown', onEditKey);
  }

  // Keep the selection helper glued to its (possibly edited) object.
  function updateSelectionHelper() {
    if (!viewer) return;
    if (edit.selected) {
      const stillThere = viewer.entitiesById.get(String(edit.selected.def.id)) === edit.selected;
      if (!stillThere) {
        clearSelection();
        return;
      }
      edit.helper?.update();
    }
  }

  function removePeer(id) {
    const p = peers.get(id);
    if (!p) return;
    if (viewer) viewer.scene.remove(p.avatar);
    peers.delete(id);
    updatePeerList();
  }

  function handle(msg) {
    switch (msg.type) {
      case 'welcome': {
        myPeerId = msg.peer_id;
        revision = msg.revision;
        edit.role = msg.role === 'editor' || msg.role === 'host' ? 'editor' : 'guest';
        hudSession.textContent = msg.session.name;
        // As the viewer reads it: ended with one `/`.
        files.base = msg.asset_base ? String(msg.asset_base).replace(/\/?$/, '/') : null;
        viewer = createWorldViewer(el('scene'), msg.world, { assetBase: files.base });
        wantFilesOfWorld(msg.world);
        setupEditing();
        for (const peer of msg.peers) {
          if (peer.id === myPeerId) continue;
          const avatar = makeAvatar(peer);
          avatar.visible = !!peer.presence;
          if (peer.presence) avatar.position.set(...peer.presence.position);
          peers.set(peer.id, { info: peer, avatar, target: null });
          viewer.scene.add(avatar);
        }
        for (const job of msg.jobs) {
          if (job.state.state === 'queued' || job.state.state === 'running') {
            say(`Building: ${job.prompt}`);
          }
        }
        joinOverlay.style.display = 'none';
        say(`Joined ${msg.session.name}`);
        break;
      }
      case 'ops': {
        if (!viewer) break;
        if (msg.revision !== revision + 1) {
          send({ type: 'resync' });
          break;
        }
        revision = msg.revision;
        // Against the records before the ops: a patch that keeps a file
        // names nothing afresh.
        wantFilesOfOps(msg.ops);
        viewer.applyOps(msg.ops);
        break;
      }
      case 'snapshot': {
        clearSelection();
        if (viewer) viewer.dispose();
        // The files that arrived draw at once; new ones are asked for.
        viewer = createWorldViewer(el('scene'), msg.world, { assetBase: files.base });
        wantFilesOfWorld(msg.world);
        revision = msg.revision;
        // Re-add avatars to the new scene.
        for (const p of peers.values()) viewer.scene.add(p.avatar);
        break;
      }
      case 'peer_joined': {
        if (!viewer || msg.peer.id === myPeerId) break;
        const avatar = makeAvatar(msg.peer);
        avatar.visible = false;
        peers.set(msg.peer.id, { info: msg.peer, avatar, target: null });
        viewer.scene.add(avatar);
        updatePeerList();
        say(`${msg.peer.name} joined`);
        break;
      }
      case 'peer_left': {
        const p = peers.get(msg.peer_id);
        if (p) say(`${p.info.name} left`);
        removePeer(msg.peer_id);
        break;
      }
      case 'presence': {
        const p = peers.get(msg.peer_id);
        if (!p) break;
        p.target = msg.presence;
        p.avatar.visible = true;
        break;
      }
      case 'job': {
        const s = msg.job.state;
        if (s.state === 'running') say(`Building: ${msg.job.prompt}`);
        else if (s.state === 'done') say('Build finished');
        else if (s.state === 'failed') say(`Build failed: ${s.reason}`);
        else if (s.state === 'rejected') say(`Prompt rejected: ${s.reason}`);
        break;
      }
      case 'chat':
        addChatLine(msg.from.name, msg.text, msg.kind);
        break;
      case 'reject':
        // Held for its while: the files the resync asks again for do not
        // replace it.
        say(`Edit rejected: ${msg.reason}`, false, 'held');
        // Our optimistic edit diverged; take the authoritative state.
        send({ type: 'resync' });
        break;
      case 'error':
        joinError.textContent = msg.reason;
        joinOverlay.style.display = '';
        if (ws) ws.close();
        break;
      case 'pong':
        break;
      case 'asset_chunk':
        fileChunk(msg);
        break;
      case 'asset_unavailable':
        fileUnavailable(msg);
        break;
      case 'asset_queued':
        fileQueued(msg);
        break;
      default:
        break;
    }
  }

  function connect(name) {
    joinError.textContent = '';
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    // The session endpoint lives next to this page: `/session` when a host
    // serves the page at `/`, `/r/<code>/session` behind the relay.
    const basePath = location.pathname.replace(/\/$/, '');
    ws = new WebSocket(`${proto}//${location.host}${basePath}/session`);
    ws.onopen = () => {
      send({ type: 'hello', protocol: 1, name, token: token || undefined, client: 'web' });
    };
    ws.onmessage = (event) => {
      let msg;
      try { msg = JSON.parse(event.data); } catch { return; }
      handle(msg);
    };
    ws.onclose = () => {
      closeFiles();
      if (joinOverlay.style.display !== 'none') return; // failed before join
      say('Disconnected — reload to rejoin', true, 'held');
      for (const id of [...peers.keys()]) removePeer(id);
    };
    ws.onerror = () => {
      joinError.textContent = 'Could not reach the session.';
    };
  }

  joinBtn.addEventListener('click', () => {
    const name = nameInput.value.trim();
    if (!name) { joinError.textContent = 'Pick a name first.'; return; }
    localStorage.setItem('localgpt.session.name', name);
    joinBtn.disabled = true;
    connect(name);
  });

  chatInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && chatInput.value.trim()) {
      const text = chatInput.value.trim();
      if (text === '/undo') {
        send({ type: 'undo' });
      } else {
        send({ type: 'chat', text });
      }
      chatInput.value = '';
    }
    e.stopPropagation();
  });

  promptInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && promptInput.value.trim()) {
      const target = viewer ? viewer.controls.target : { x: 0, y: 0, z: 0 };
      send({
        type: 'prompt',
        request_id: crypto.randomUUID(),
        text: promptInput.value.trim(),
        anchor: [target.x, 0, target.z],
      });
      say('Prompt sent…');
      promptInput.value = '';
    }
    e.stopPropagation();
  });

  // Presence at 5 Hz, plus avatar interpolation.
  setInterval(() => {
    if (!viewer || !ws || ws.readyState !== WebSocket.OPEN) return;
    const p = viewer.camera.position;
    const t = viewer.controls.target;
    send({ type: 'presence', position: [p.x, p.y, p.z], look_at: [t.x, t.y, t.z] });
  }, 200);

  function animateAvatars() {
    requestAnimationFrame(animateAvatars);
    updateSelectionHelper();
    for (const p of peers.values()) {
      if (!p.target) continue;
      p.avatar.position.lerp(new THREE.Vector3(...p.target.position), 0.25);
      const look = new THREE.Vector3(...p.target.look_at);
      if (look.distanceToSquared(p.avatar.position) > 0.01) p.avatar.lookAt(look);
    }
  }
  animateAvatars();

  // Debug/testing handle.
  window.__session = {
    get viewer() { return viewer; },
    get revision() { return revision; },
    get role() { return edit.role; },
    get files() { return { drawn: [...files.urls.keys()], asked: [...files.seen], outstanding: files.out.size, closed }; },
    selectByName(name) {
      const rec = viewer?.entities.get(name);
      if (rec) select(rec);
      return !!rec;
    },
    get selected() { return edit.selected?.def.name || null; },
    submitTransform,
    submitOps,
  };
}
