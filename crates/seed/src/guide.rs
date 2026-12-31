//! What an agent reads to write a seed world: the settings and the program,
//! as this version takes them. The lists come from the tables the reader
//! uses, so the guide cannot name a word the reader does not know.

use crate::recipe::{AIRS, KINDS, LANDS, SEAS, WHERE};

/// The guide, for whoever turns a person's idea into a seed file.
pub fn guide() -> String {
    let words = |l: &[&str]| l.join(" | ");
    format!(
        r##"# A world from an idea

A seed world is a small file: settings, a line holding only `---`, then a
program. A number (the seed) decides everything the two leave open, so the
same file and number are the same world on every machine, and another number
is a variation of it. People walk through it. Turn the idea into one place
with a clear landmark, a mood, and something to discover.

    {{"name":"Quiet well","land":"hills","relief":25,"sea":"none","mid":"#6f9a52","skyTop":"#3f7fc4","skyLow":"#dfe9ee","sunHeight":12,"plants":[{{"kind":"birch","amount":40,"color":"#c9c04b","color2":"#e8e4d8"}}]}}
    ---
    let stones=10;
    let y=ground(0,0);flatten(0,0,9,y);paint(0,0,5,"#9a8f7c");
    function well(){{
      for(let i=0;i<stones;i++){{let a=i/stones*TAU;push();move(cos(a)*2,y,sin(a)*2);turn(-a);color(shade("#a9a294",rnd(-.1,.1)));box(0,0,0,.6,1,1.3);pop()}}
      color("#ffd070");glow(1);ball(0,y+2.6,0,.3);glow(0);lamp(0,y+2.6,0,12,"#ffd070")}}
    well();start(3,26)

## Settings

One flat JSON object. Colours are "#rrggbb". Leave out what you do not need.

- `name`: two to five words
- `land`: {lands}
- `relief` 0-120 (height of the land in metres), `rough` 0-100, `size` 0-100
  (small to wide shapes)
- `far`: same | peaks | sea (what lies on the horizon)
- `sea`: {seas}; `seaLevel` -40..60 in metres (hills and plains sit around
  0); `seaColor`
- `low`, `mid`, `high`, `cliff`: ground colours, from shore or valley floor up
  to the tops, and steep faces
- `skyTop`, `skyLow`, `sunColor`; `sunHeight` -20..90 degrees (below 0 is
  night, 5-15 is golden light); `sunTurn` 0-359
- `light` 0-100 (soft light everywhere, 50 is normal), `stars` 0-100, `clouds`
  0-100, `moons` 0-3, `aurora` 0-100, `haze` 0-100 (25 is clear, 60 is misty)
- `air`: {airs}; `airAmount` 0-100; `airColor`
- `grass` 0-100, `grassTall` 0-100, `grassColor`
- `plants`: up to 6 of {{"kind", "amount" 0-100, "size" percent 10-500,
  "color", "color2", "where"}}
  - `kind`: {kinds}
  - `color` is the leaves, cap or stone; `color2` the trunk, stem or spots;
    `where`: {place}

## The program

It looks like JavaScript but is a small language of its own: numbers, lists,
`let`, `if`, `else`, `for`, `for of`, `while`, functions at the top level,
`return`, `break`, `continue`, `? :` and the usual signs. It has no objects,
text, arrow functions or Math. A quoted "#rrggbb" is a colour. Angles are
radians. One unit is one metre, y is up, the world is 384 m square around 0,0,
and people are 1.7 m tall. Build the main place within 70 m of 0,0.

- `function land(x,z,h){{...return h}}`, when there is one, reshapes the ground
  before anything is built. It may use maths and noise, not building commands,
  and only names set above the first building command.
- Maths: `sin cos tan atan atan2 sqrt abs sign floor ceil round trunc min max
  pow exp log hypot mod(a,b) clamp(v,a,b) lerp(a,b,t) smooth(a,b,v)`,
  `noise(x,z)` (-1..1) and `ridge(x,z)` (0..1, sharp crests; divide x and z by
  10-60 first), `PI TAU`
- Random: `rnd() rnd(max) rnd(a,b) irnd(a,b) chance(p) pick(a,b,...)`
- `apart chimney {{ … }}` draws random numbers of its own, by the name you give
  it, and shifts nothing outside. To change a world that stands, wrap what you
  add in one, and everything else stays where it was. A line like `@612;` in a
  program you are given does the same job, saying which random number to go on
  from: leave it where it is
- Ground: `ground(x,z)` height; `slope(x,z)`; `wet(x,z)` is it under the sea;
  `SEA` the sea level;
  `flatten(x,z,r)` or `flatten(x,z,r,height)`; `raise(x,z,r,metres)`;
  `paint(x,z,r,colour)`; `trail(x1,z1,x2,z2,width,colour)`; `clear(x,z,r)`
  keeps plants away
- Pen: `color(c) glow(0..1) solid(0 or 1)`; `mix(c1,c2,t)` and
  `shade(c,-1..1)` give colours
- Moving the pen: `push() pop() move(x,y,z)`, `turn(a)` around y, `tilt(a)`
  around x, `roll(a)` around z, `grow(s)`
- Shapes: `box(x,y,z,w,h,d,taper=1) cyl(x,y,z,r,h,taper=1) cone(x,y,z,r,h)
  gem(x,y,z,r,h) roof(x,y,z,w,h,d)` stand on y; `ball(x,y,z,r,ry=r)` and
  `ring(x,y,z,r,thickness)` are centred on y, and a ring lies flat until you
  `tilt(PI/2)`. `taper` is the size of the top: 0 is a point.
- Motion: inside `push()` and `pop()`, `spin(turns per minute)` turns
  everything drawn after it around the pen's place, `bob(metres,seconds)`
  floats it up and down
- Light: `lamp(x,y,z,reach,colour)` lights the land around it; put one beside
  glowing shapes. At most 60.
- `plant("pine",x,z,size)` plants one; `start(x,z,lookX,lookZ,lookHeight=5)`
  says where a person begins, 20-45 m from the landmark and facing it

Ask `ground(x,z)` before you place things, use `max(ground(x,z),SEA)` near
water, and flatten under buildings. Use loops with `rnd()` for variety, and
vary colours with `shade()`. Things people may climb need steps no higher than
0.5 m. Use at most 1500 shapes. The program travels inside a share code, so
keep it under 3000 characters.

## What becomes a thing

- Every call of a function that draws becomes one entity, named after the
  function and which call it was: `house-1`, `house-2`, `bridge`. Everything
  under an outermost `push()` … `pop()` outside a function is `part-1`,
  `part-2`; what is left is `rest`. So write a function for each kind of thing
  (`house`, `well`, `windmill`): a person can then move the second house by
  hand, and the next run leaves it where they put it.
- Name the numbers someone may want to change at the top, alone:
  `let houses=8;`. They can be set later without touching the program.

## Sound

It comes from what the place holds, and changes as a person walks: water and
lava at their edges, wind with height and open ground, leaves by trees, birds
by day, an owl, crickets or frogs by night, rain, crystals that ring, a hum
from what glows, a sweep from big things that turn. A function whose name says
it is a fire (`campfire`, `torch`, `forge`), falling water (`fountain`,
`waterfall`, `spring`) or a machine (`engine`, `reactor`, `portal`) sounds
like one.
"##,
        lands = words(&LANDS),
        seas = words(&SEAS),
        airs = words(&AIRS),
        kinds = words(&KINDS),
        place = words(&WHERE),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{answer, build, run};

    #[test]
    fn the_guides_own_example_is_a_world() {
        let guide = guide();
        let example: Vec<&str> = guide
            .lines()
            .take_while(|l| !l.starts_with("## "))
            .filter_map(|l| l.strip_prefix("    "))
            .collect();
        let read = answer::read(&example.join("\n")).unwrap();
        assert_eq!(read.recipe.name, "Quiet well");
        let world = build(7, &read.recipe.clone().accept().unwrap());
        assert_eq!(world.notes, []);
        assert_eq!((world.parts.len(), world.lamps.len()), (11, 1));
        assert_eq!(world.groups.len(), 1);
    }

    #[test]
    fn the_guide_names_every_command() {
        let guide = guide();
        for name in run::commands() {
            assert!(guide.contains(name), "the guide leaves out {name}");
        }
    }
}
