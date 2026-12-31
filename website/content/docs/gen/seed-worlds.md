---
title: "Seed worlds"
description: "A whole place to walk in from a number, a share code or an idea: the same world every time, committed to the package's history as one change, sounds included, and made again without losing what you edited by hand."
---

# Seed worlds

A seed world is a place you can walk in, made by a program from a number: the land and what lies beyond it, the sky, the water, the plants, the buildings, the lamps and the sounds. The same number makes the same place on every computer. An idea in words becomes one too: the coding agent in your terminal writes a page of settings and a small program, which is all that is kept of the idea, and the place is built from them.

```bash
localgpt-app --seed              # a new number, opened to walk in
localgpt-app --seed 14           # number 14: a lantern village in a pine valley
localgpt-app --seed w1-14-N8JHYZCF  # a share code
localgpt-app --seed mill.seed    # a seed file
```

The world is an ordinary `.world` package, kept in Gen's workspace under `seeds/` and opened as a [live canvas](/docs/gen/live-canvas/). Everything in it is an entity you can select, move, change or delete, and any reader of the Open World Format shows it.

## In the window {#window}

You start on foot: **W A S D** walks, **Shift** runs, **Space** jumps, a right-drag looks around, and **Tab** flies and lands again. A click selects a house, a lamp or a tree to change; the ground and the water are left alone, and the outliner has them. What you hear changes with where you stand: wind on a ridge, leaves under trees, rain that is duller under a roof, water near a shore, birds by day and insects by night, and your own steps on grass, sand, stone, wood or snow.

**Seed**, in the bar, holds the rest:

- the place's name, its number, and **Copy code**: the code rebuilds it anywhere, here, on the command line or on another computer
- the numbers its program names, to turn: 8 houses, then 12
- **New number**: another place from the same settings and program
- a field for a share code or a number
- **From an idea**: what you write goes into the terminal in front as one line, not sent, or onto the clipboard. The agent you run there reads it when you press Enter. The app runs no agent and calls no model
- the seed worlds this history holds, each a click away

In a window that is no live canvas, a new seed world opens in a window of its own.

## Made again, your edits kept {#again}

A seed world is one entry in the history, however many things it makes. The entry holds the number, the settings, the program and the generator's version, beside the things and sounds they made, so the history says how the place came about and a reader that knows nothing of generators still has the whole world.

Turn a number, take another one, or have the agent change the program, and the place is made again as one more entry:

- a thing keeps its identity by its name (`lantern-mill/house-3`), so what is made again is the same thing, changed
- what you changed by hand stays as you left it, field by field: a house you moved keeps its new place and takes the program's new colour. A name you give counts as a change like any other
- what you deleted stays deleted, and so does what the program would put under it. A lamp you took off a house before pulling the house down stays where you put it
- what you changed and the program no longer makes stays too, with everything under it, and is named in the receipt and in the Seed panel. Nothing you touched disappears without a word
- `--fresh` starts over: the new place in the old one's stead, hand edits and all. The old one is an entry back

Undo takes the whole of it back at once.

## For an agent, or by hand {#commands}

```bash
localgpt world seed guide                       # how to write a seed file: every setting and command, with an example
localgpt world seed check mill.seed             # build it and say what it makes, or which line is wrong
localgpt world seed make mill.seed -m "an old mill at dusk"   # commit it: a file, a code or a number
localgpt world seed set houses=12 relief=60     # change numbers and settings, and make it again
localgpt world seed number                      # another number
localgpt world seed code                        # the share code
localgpt world seed file                        # the seed file of the world that stands
localgpt world seed list                        # every seed world this history holds
```

Over MCP the same is one tool, `world_seed`, of [`localgpt world mcp`](/docs/cli-commands/#world). A mistake in a program is answered with its line, and nothing is committed.

The program runs in a small language of its own, with no files, no network, no clock and no chance but the number. It stops at a fixed count of steps, at the same step on every machine, so a program that never ends is the same world everywhere too.

## What a share code carries {#codes}

A number alone is a short code. A place written from an idea carries its settings and its program, squeezed: about a thousand characters. The code also holds a print of the world, so a computer that built something else would say so. A code that starts with `w2-` is a world whose program was changed while the rest of it stayed in place; it opens the same way. What you changed by hand is in the package, not in the code: share the package, or [a link to it](/docs/cli-commands/#world), for that.

## What the format holds, and what the window adds {#format}

The package holds the land, the things, the plants, the lamps, the light and the sounds. While a seed world stands on a canvas, the window also draws what the format has no words for yet: the clouds and stars, moving water, grass near you, the glow round lamps, and what drifts in the air. None of that is written to the package. Another viewer shows the place without it.
