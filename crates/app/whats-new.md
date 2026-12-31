# What's new

The desktop app's own short list of what changed for a person using it,
built into the app and opened from **What's new** in its bar. The
changelog is the developers' record; this is not a copy of it.

How it is written:

- One section per release, newest first. Its heading is `## X.Y.Z`, the
  release's version, or `## Next` for work not released yet, which only the
  first section may be.
- Under a heading, three to seven items, each a `- ` line holding one or two
  plain sentences: something a person can now do, or will notice. No crate
  names, commands' internals, dependencies or file paths; no backticks or
  asterisks, since the app shows the words as they are.
- Before tagging a release, rename `## Next` to the version (see
  `docs/releasing.md`). A test refuses a workspace version with no section
  of its own, so a release nobody wrote up fails before its tag.

Everything above the first `## ` heading, this included, is not shown.

## Next

- Voice, in the bar (not on an Intel Mac), types what you say at an agent's prompt or in the document, in 25 European languages, with a model that runs on your computer once you install it. Shift+⌘E starts and ends it, and nothing is sent until you press Enter.
- Share, in the bar, hosts a session over the world in the window: people on this network, or elsewhere through a relay, watch, walk and talk in it, and Stop sharing ends it.
- The same panel joins someone else's session, by address or found on this network, in a window of its own, and lists the sessions you have shared, each to replay as a time-lapse or to save as one world file.
- Actors and cameras can move on keyed tracks, and on a live canvas a world with a running time follows the timeline's playhead: it holds still while the playhead is paused and moves when you seek.
- Looking through a shot, a keyed camera aims and focuses on a keyed actor where both are at that moment, and the shots' thumbnails follow.
- Keys, in the bar, or the question mark wherever nothing is being typed, lists every key the window has, and a quiet line under the panels shows the few that apply right now. What's new, beside it, opens this list.
- On a live canvas, the history says how many things the world holds at each version, and a right-click on a version bookmarks it under a name that stays there while new edits land.

## 0.7.0

- Audio, in the bar (not on an Intel Mac), lists the optional audio models with what each does, its download and its licence, and installs or removes each one.
- The app's terminals have LocalGPT's command line ready in them, with nothing else to install.
- A sound file placed on a thing in the world plays from where the thing is, and looping files of one length play in step.
- The outliner marks a thing an agent's proposal is waiting on, and a thing another author has edited.
- The mode that opens a Markdown file as a world is called Document now.
