//! The core's own places and buildings: what a world is made from when it
//! has only a number.
//!
//! Their text has a second job. It is most of what the share codes are
//! packed against ([`crate::code`]), so a letter changed here makes every
//! code shared so far unreadable. They are fixed for this version of the
//! core; new ones belong to the next.

use crate::maths::{Pcg, clamp, round, stream};
use crate::recipe::{FIELDS, Kind, Plants, Recipe, Settings, at, hex_color};
use crate::world::VERSION;

/// Settings by name, each a word, a number or a colour as text.
type Row = (&'static str, &'static str);

pub struct Place {
    pub name: &'static str,
    settings: &'static [Row],
    /// Kind, amount, size, colour, second colour, where.
    plants: &'static [(
        &'static str,
        i32,
        i32,
        &'static str,
        &'static str,
        &'static str,
    )],
    /// For the buildings: A walls, B accent, C leaf, D dark, G light.
    palette: [&'static str; 5],
}

pub const PLACES: [Place; 11] = [
    Place {
        name: "Pine valley",
        settings: &[
            ("land", "mountains"),
            ("relief", "62"),
            ("rough", "45"),
            ("size", "55"),
            ("far", "peaks"),
            ("sea", "water"),
            ("seaLevel", "3"),
            ("seaColor", "#2f7f97"),
            ("low", "#b9ac86"),
            ("mid", "#6f9a4e"),
            ("high", "#eef3f6"),
            ("cliff", "#7a7770"),
            ("skyTop", "#2f74c0"),
            ("skyLow", "#cfe4ee"),
            ("sunColor", "#fff0cf"),
            ("sunHeight", "34"),
            ("light", "52"),
            ("clouds", "45"),
            ("haze", "26"),
            ("grass", "75"),
            ("grassTall", "45"),
            ("grassColor", "#86ad4c"),
            ("air", "pollen"),
            ("airAmount", "18"),
            ("airColor", "#fff6c8"),
        ],
        plants: &[
            ("pine", 78, 125, "#2f6146", "#5b4331", "all"),
            ("birch", 30, 100, "#a9bf4b", "#e3ddd0", "low"),
            ("rock", 40, 100, "#85837c", "#6c6a64", "all"),
            ("flower", 45, 100, "#e8c84a", "#5d8a3c", "low"),
        ],
        palette: ["#b9b2a2", "#a8472f", "#5f9a4a", "#5a4636", "#ffc873"],
    },
    Place {
        name: "Ember canyon",
        settings: &[
            ("land", "canyon"),
            ("relief", "58"),
            ("rough", "55"),
            ("size", "60"),
            ("far", "same"),
            ("sea", "none"),
            ("low", "#d79a5e"),
            ("mid", "#c97b45"),
            ("high", "#e2ac72"),
            ("cliff", "#a24f2e"),
            ("skyTop", "#3d6fa8"),
            ("skyLow", "#f3c79c"),
            ("sunColor", "#ffd29a"),
            ("sunHeight", "15"),
            ("light", "48"),
            ("clouds", "28"),
            ("haze", "34"),
            ("grass", "10"),
            ("grassTall", "30"),
            ("grassColor", "#c2a45a"),
            ("air", "none"),
        ],
        plants: &[
            ("cactus", 42, 120, "#5f8a55", "#e0608a", "low"),
            ("bush", 36, 80, "#a39a55", "#c98f4a", "all"),
            ("boulder", 30, 100, "#b5653c", "#8f4a2c", "all"),
            ("deadtree", 10, 110, "#6e5240", "#6e5240", "all"),
        ],
        palette: ["#d2a679", "#2f8f8a", "#7f9a55", "#6b4129", "#ffb45e"],
    },
    Place {
        name: "Glowcap forest",
        settings: &[
            ("land", "hills"),
            ("relief", "30"),
            ("rough", "40"),
            ("size", "45"),
            ("far", "peaks"),
            ("sea", "water"),
            ("seaLevel", "-4"),
            ("seaColor", "#1c5a78"),
            ("low", "#2c4a50"),
            ("mid", "#26524a"),
            ("high", "#3d6a66"),
            ("cliff", "#39424f"),
            ("skyTop", "#0a1030"),
            ("skyLow", "#2a4a78"),
            ("sunColor", "#a9c8ff"),
            ("sunHeight", "-12"),
            ("light", "48"),
            ("stars", "80"),
            ("clouds", "20"),
            ("moons", "2"),
            ("haze", "38"),
            ("grass", "70"),
            ("grassTall", "45"),
            ("grassColor", "#2f7a6a"),
            ("air", "fireflies"),
            ("airAmount", "70"),
            ("airColor", "#9dffd0"),
        ],
        plants: &[
            ("mushroom", 70, 230, "#46c7c0", "#cfe8e0", "all"),
            ("fern", 75, 150, "#2f8a70", "#2f8a70", "all"),
            ("mushroom", 45, 80, "#d06ad8", "#e6d8f0", "all"),
            ("willow", 22, 150, "#2a6f78", "#3c3a4c", "low"),
        ],
        palette: ["#7c86a0", "#7a4fb0", "#2f8a70", "#33304a", "#8affd8"],
    },
    Place {
        name: "Warm islands",
        settings: &[
            ("land", "archipelago"),
            ("relief", "48"),
            ("rough", "35"),
            ("size", "50"),
            ("far", "same"),
            ("sea", "water"),
            ("seaLevel", "0"),
            ("seaColor", "#12a0ac"),
            ("low", "#f0dfae"),
            ("mid", "#74ab4c"),
            ("high", "#8a8d70"),
            ("cliff", "#8f8066"),
            ("skyTop", "#1f7fd0"),
            ("skyLow", "#d5eef2"),
            ("sunColor", "#fff4d6"),
            ("sunHeight", "52"),
            ("light", "58"),
            ("clouds", "50"),
            ("haze", "18"),
            ("grass", "55"),
            ("grassTall", "35"),
            ("grassColor", "#8fbf52"),
            ("air", "none"),
        ],
        plants: &[
            ("palm", 74, 125, "#4f9a45", "#a08560", "low"),
            ("bush", 50, 110, "#4f9450", "#f06a8a", "all"),
            ("oak", 30, 95, "#4c8f49", "#6a5138", "high"),
            ("coral", 55, 110, "#ff8a70", "#ffd0b0", "underwater"),
            ("rock", 26, 110, "#8f8a7c", "#77705f", "shore"),
        ],
        palette: ["#efe6d2", "#e2603c", "#4f9a45", "#7b5a3c", "#ffd27a"],
    },
    Place {
        name: "Amber hills",
        settings: &[
            ("land", "hills"),
            ("relief", "42"),
            ("rough", "35"),
            ("size", "62"),
            ("far", "peaks"),
            ("sea", "water"),
            ("seaLevel", "-7"),
            ("seaColor", "#3f6d7c"),
            ("low", "#b79a62"),
            ("mid", "#b98a3e"),
            ("high", "#8f7a4c"),
            ("cliff", "#7d6a55"),
            ("skyTop", "#5d86b4"),
            ("skyLow", "#f4d9b4"),
            ("sunColor", "#ffd9a0"),
            ("sunHeight", "20"),
            ("light", "50"),
            ("clouds", "52"),
            ("haze", "38"),
            ("grass", "85"),
            ("grassTall", "60"),
            ("grassColor", "#d0a04a"),
            ("air", "petals"),
            ("airAmount", "28"),
            ("airColor", "#e08a3c"),
        ],
        plants: &[
            ("oak", 62, 135, "#d8712c", "#5a4030", "all"),
            ("birch", 52, 125, "#edb83c", "#e9e2d6", "all"),
            ("bush", 34, 90, "#b8482c", "#e8c050", "all"),
            ("reed", 50, 110, "#b89a50", "#6b4a2c", "shore"),
        ],
        palette: ["#d9cbb0", "#8e3b2c", "#d8712c", "#5a4030", "#ffd27a"],
    },
    Place {
        name: "Aurora ice",
        settings: &[
            ("land", "plains"),
            ("relief", "52"),
            ("rough", "45"),
            ("size", "55"),
            ("far", "peaks"),
            ("sea", "ice"),
            ("seaLevel", "0"),
            ("seaColor", "#5f9dbb"),
            ("low", "#dce9f2"),
            ("mid", "#e9f1f7"),
            ("high", "#ffffff"),
            ("cliff", "#7f95a8"),
            ("skyTop", "#07142f"),
            ("skyLow", "#2c5878"),
            ("sunColor", "#bcd8ff"),
            ("sunHeight", "-10"),
            ("light", "55"),
            ("stars", "90"),
            ("clouds", "8"),
            ("moons", "1"),
            ("aurora", "90"),
            ("haze", "26"),
            ("grass", "0"),
            ("air", "snow"),
            ("airAmount", "45"),
            ("airColor", "#ffffff"),
        ],
        plants: &[
            ("pine", 42, 130, "#6f9aa8", "#4a4652", "all"),
            ("crystal", 26, 110, "#7fd6ff", "#7fd6ff", "all"),
            ("boulder", 22, 100, "#8ea4b5", "#c8d8e4", "all"),
        ],
        palette: ["#c9d9e6", "#3f7ea8", "#6f9aa8", "#46546a", "#9fe8ff"],
    },
    Place {
        name: "Ash country",
        settings: &[
            ("land", "crater"),
            ("relief", "56"),
            ("rough", "60"),
            ("size", "45"),
            ("far", "peaks"),
            ("sea", "lava"),
            ("seaLevel", "-2"),
            ("seaColor", "#ff5a1c"),
            ("low", "#4a3f3c"),
            ("mid", "#5c4f4a"),
            ("high", "#776862"),
            ("cliff", "#40363a"),
            ("skyTop", "#2a1a24"),
            ("skyLow", "#a8452c"),
            ("sunColor", "#ff9a5a"),
            ("sunHeight", "7"),
            ("light", "74"),
            ("clouds", "70"),
            ("haze", "46"),
            ("grass", "6"),
            ("grassTall", "25"),
            ("grassColor", "#6a4a3a"),
            ("air", "embers"),
            ("airAmount", "75"),
            ("airColor", "#ff8a3c"),
        ],
        plants: &[
            ("deadtree", 40, 130, "#2c2422", "#2c2422", "all"),
            ("boulder", 46, 120, "#463c3a", "#33292a", "all"),
            ("crystal", 16, 90, "#ff7a3c", "#ff7a3c", "low"),
        ],
        palette: ["#6b5f5c", "#a8331c", "#6a3a2a", "#2f2626", "#ff9a44"],
    },
    Place {
        name: "Cloud isles",
        settings: &[
            ("land", "archipelago"),
            ("relief", "78"),
            ("rough", "40"),
            ("size", "34"),
            ("far", "sea"),
            ("sea", "cloud"),
            ("seaLevel", "0"),
            ("seaColor", "#ffe6ea"),
            ("low", "#cdbb95"),
            ("mid", "#86b86a"),
            ("high", "#d8e0c0"),
            ("cliff", "#a88f86"),
            ("skyTop", "#5a7fd6"),
            ("skyLow", "#ffd3d6"),
            ("sunColor", "#ffe2c4"),
            ("sunHeight", "18"),
            ("light", "62"),
            ("stars", "12"),
            ("clouds", "42"),
            ("moons", "1"),
            ("haze", "20"),
            ("grass", "70"),
            ("grassTall", "35"),
            ("grassColor", "#a4cc78"),
            ("air", "petals"),
            ("airAmount", "40"),
            ("airColor", "#ffb8d0"),
        ],
        plants: &[
            ("oak", 60, 115, "#f4a6bf", "#7a5a52", "all"),
            ("willow", 24, 110, "#f7bccd", "#7a5a52", "low"),
            ("flower", 60, 110, "#ffffff", "#7ab060", "all"),
            ("bush", 34, 90, "#8cc27c", "#ffe0ea", "all"),
        ],
        palette: ["#f4ead9", "#5a86c8", "#f4a6bf", "#7a5a52", "#ffe09a"],
    },
    Place {
        name: "Red world",
        settings: &[
            ("land", "mesa"),
            ("relief", "60"),
            ("rough", "45"),
            ("size", "58"),
            ("far", "same"),
            ("sea", "water"),
            ("seaLevel", "-3"),
            ("seaColor", "#5a3f9a"),
            ("low", "#c98a86"),
            ("mid", "#b4576a"),
            ("high", "#e0a0a0"),
            ("cliff", "#7a3450"),
            ("skyTop", "#2c2a5e"),
            ("skyLow", "#f0a08a"),
            ("sunColor", "#ffc6a0"),
            ("sunHeight", "11"),
            ("light", "54"),
            ("stars", "35"),
            ("clouds", "30"),
            ("moons", "3"),
            ("haze", "34"),
            ("grass", "60"),
            ("grassTall", "65"),
            ("grassColor", "#d8788a"),
            ("air", "pollen"),
            ("airAmount", "30"),
            ("airColor", "#ffd8b0"),
        ],
        plants: &[
            ("coral", 42, 230, "#8a5ac8", "#8a5ac8", "all"),
            ("mushroom", 34, 170, "#f0a040", "#f4e0c8", "low"),
            ("fern", 50, 140, "#5a4fb0", "#5a4fb0", "all"),
            ("rock", 34, 120, "#8a4a5c", "#6a3448", "all"),
        ],
        palette: ["#e4c6b4", "#4a3f98", "#8a5ac8", "#4a2c44", "#ffd884"],
    },
    Place {
        name: "Mist moor",
        settings: &[
            ("land", "plains"),
            ("relief", "70"),
            ("rough", "50"),
            ("size", "40"),
            ("far", "same"),
            ("sea", "water"),
            ("seaLevel", "-1"),
            ("seaColor", "#5f7672"),
            ("low", "#8a8562"),
            ("mid", "#76805a"),
            ("high", "#96927e"),
            ("cliff", "#6e6c66"),
            ("skyTop", "#8fa3ad"),
            ("skyLow", "#d9dcd8"),
            ("sunColor", "#fff2dc"),
            ("sunHeight", "24"),
            ("light", "60"),
            ("clouds", "85"),
            ("haze", "62"),
            ("grass", "95"),
            ("grassTall", "75"),
            ("grassColor", "#9a9a5c"),
            ("air", "rain"),
            ("airAmount", "40"),
            ("airColor", "#dfe8ea"),
        ],
        plants: &[
            ("deadtree", 26, 130, "#574c44", "#574c44", "all"),
            ("reed", 72, 130, "#8f9258", "#5e4a34", "shore"),
            ("bush", 44, 100, "#8a6a8c", "#c79ad0", "all"),
            ("boulder", 26, 110, "#7c7c76", "#64665e", "all"),
        ],
        palette: ["#a7a498", "#5c7a6c", "#76805a", "#4c443c", "#ffdca0"],
    },
    Place {
        name: "White dunes",
        settings: &[
            ("land", "dunes"),
            ("relief", "44"),
            ("rough", "20"),
            ("size", "48"),
            ("far", "same"),
            ("sea", "water"),
            ("seaLevel", "3"),
            ("seaColor", "#1f8f9a"),
            ("low", "#e9d6a8"),
            ("mid", "#ecd29a"),
            ("high", "#f6e6bf"),
            ("cliff", "#d2ad74"),
            ("skyTop", "#1d64b4"),
            ("skyLow", "#f2e4c8"),
            ("sunColor", "#fff0cc"),
            ("sunHeight", "44"),
            ("light", "56"),
            ("clouds", "10"),
            ("haze", "24"),
            ("grass", "6"),
            ("grassTall", "30"),
            ("grassColor", "#b8ac62"),
            ("air", "none"),
        ],
        plants: &[
            ("palm", 60, 120, "#5d9a48", "#a78a62", "shore"),
            ("cactus", 14, 110, "#6a9460", "#f0708a", "all"),
            ("reed", 60, 110, "#86a058", "#7a5a38", "shore"),
            ("rock", 12, 120, "#c9a878", "#a88858", "all"),
        ],
        palette: ["#f2e6ca", "#2a7fa8", "#5d9a48", "#8a6238", "#ffd070"],
    },
];

pub struct Building {
    pub name: &'static str,
    pub program: &'static str,
}

pub const BUILDINGS: [Building; 12] = [
    Building {
        name: "Stone ring",
        program: r#"let n=irnd(9,14),r=rnd(13,18),y=max(ground(0,0),SEA+1.5),h=rnd(5,7);flatten(0,0,r+5,y);paint(0,0,r-4,D);trail(0,r+4,0,r+60,3.5,D);
for(let i=0;i<n;i++){let a=i/n*TAU,b=(i+.5)/n*TAU,q=r*cos(PI/n);push();move(cos(a)*r,y-.4,sin(a)*r);turn(-a);color(shade(A,rnd(-.18,.08)));box(0,0,0,1.3,h,2.1,rnd(.8,.95));color(G);glow(1);box(-.62,h*.4,0,.1,1.4,.22);glow(0);pop();
if(chance(.6)){push();move(cos(b)*q,y+h-.4,sin(b)*q);turn(-b);color(shade(A,rnd(-.1,.1)));box(0,0,0,1.5,1,TAU*r/n+1);pop()}}
color(A);cyl(0,y,0,3.2,.6);cyl(0,y+.6,0,2.2,.6);color(G);glow(1);spin(4);bob(.4,5);gem(0,y+2.4,0,.9,3.2);spin(0);bob(0);glow(0);lamp(0,y+3.6,0,24,G);start(0,r+24)"#,
    },
    Building {
        name: "Lantern village",
        program: r#"function house(x,z,a,w,d,h){let y=max(ground(x,z),SEA+1);flatten(x,z,w*.8,y);push();move(x,y-.3,z);turn(a);color(shade(A,rnd(-.08,.08)));box(0,0,0,w,h+.3,d);color(shade(B,rnd(-.15,.1)));roof(0,h+.25,0,w+1,h*.8,d+1.4);color(D);box(0,.3,d/2,1.1,2.1,.2);box(w*.3,h,-d*.2,.8,h*.9,.8);color(G);glow(1);box(w*.3,1.5,d/2,.9,.9,.12);box(-w*.3,1.5,d/2,.9,.9,.12);glow(0);lamp(0,2.2,d/2+1.5,9,G);pop()}
let y=max(ground(0,0),SEA+1.5),n=irnd(9,14);flatten(0,0,11,y);paint(0,0,8,D);
for(let i=0;i<n;i++){let a=i/n*TAU+rnd(-.1,.1),r=rnd(17,38),x=cos(a)*r,z=sin(a)*r;trail(0,0,x,z,2.6,D);house(x,z,PI/2-a+PI,rnd(5,8),rnd(5,7),rnd(3,4.2))}
color(A);cyl(0,y,0,2,1);color(D);cyl(-1.6,y,0,.12,3);cyl(1.6,y,0,.12,3);color(B);roof(0,y+3,0,4.4,1.4,3);
for(let i=0;i<8;i++){let a=(i+.5)/8*TAU,x=cos(a)*9.5,z=sin(a)*9.5;color(D);cyl(x,y,z,.08,3);color(G);glow(1);ball(x,y+3.2,z,.35);glow(0);lamp(x,y+3.2,z,8,G)}
start(3,46)"#,
    },
    Building {
        name: "Stair tower",
        program: r#"let y=max(ground(0,0),SEA+1.5),R=rnd(4.5,6),H=rnd(26,38);flatten(0,0,R+9,y);paint(0,0,R+5,D);color(A);cyl(0,y-.5,0,R,H,.82);
for(let i=0;i<H*2.6;i++){let a=i*.2,h=i*.36;if(h<H-1){let r=lerp(R,R*.82,h/H)+1;push();move(cos(a)*r,y+h,sin(a)*r);turn(-a);color(shade(A,-.12));box(0,0,0,2.4,.36,1.7);if(i%6==0){color(D);cyl(1,.3,0,.07,1.5);color(G);glow(1);ball(1,1.9,0,.2);glow(0);if(i%12==0)lamp(1,1.9,0,7,G)}pop()}}
for(let k=1;k<5;k++)for(let i=0;i<3;i++){let a=i/3*TAU+k,h=H*k/5,r=lerp(R,R*.82,k/5);push();move(cos(a)*r,y+h,sin(a)*r);turn(-a);color(G);glow(.9);box(0,0,0,.3,1.6,.7);glow(0);pop()}
color(shade(A,.1));cyl(0,y+H-1,0,R*1.35,.8);color(B);for(let i=0;i<8;i++){let a=i/8*TAU;cyl(cos(a)*R*1.1,y+H-.2,sin(a)*R*1.1,.22,4)}cone(0,y+H+3.8,0,R*1.45,6);color(G);glow(1);spin(6);gem(0,y+H+.4,0,1,2.8);spin(0);glow(0);lamp(0,y+H+2,0,34,G);start(8,R+34)"#,
    },
    Building {
        name: "Sky steps",
        program: r#"let y=max(ground(0,0),SEA+1.5),px=0,pz=26,py=max(ground(0,26),SEA+1),a=-1.4;flatten(0,30,8,py);
function rock(x,y,z,r){color(shade(A,rnd(-.15,.05)));push();move(x,y,z);turn(rnd(TAU));cyl(0,-r*.35,0,r,r*.35);push();tilt(PI);cyl(0,r*.35,0,r*.92,r*rnd(.8,1.5),.12);pop();color(C);cyl(0,-.05,0,r*.97,.3);pop()}
for(let i=0;i<34;i++){let r=i%8==7?rnd(5,7.5):rnd(1.5,2.3);a+=rnd(-.35,.55);px+=cos(a)*(r+2.2);pz+=sin(a)*(r+2.2);py+=i%8==7?.4:.75;rock(px,py,pz,r);if(i%8==7){color(D);cyl(px+2,py,pz,.1,2.6);color(G);glow(1);ball(px+2,py+2.8,pz,.4);glow(0);lamp(px+2,py+2.8,pz,12,G);color(B);for(let k=0;k<3;k++){let b=rnd(TAU),q=r*.6;cone(px+cos(b)*q,py+.2,pz+sin(b)*q,.9,rnd(2.5,4))}}px+=cos(a)*r*.5;pz+=sin(a)*r*.5}
color(G);glow(1);push();move(px,py+4,pz);tilt(PI/2);spin(5);ring(0,0,0,3,.25);pop();lamp(px,py+4,pz,20,G);glow(0);start(-4,40,0,0)"#,
    },
    Building {
        name: "Windmills",
        program: r#"function mill(x,z,s){let y=max(ground(x,z),SEA+1);flatten(x,z,5*s,y);push();move(x,y-.3,z);turn(atan2(-x,40-z)+rnd(-.4,.4));grow(s);color(A);cyl(0,0,0,2.6,9,.68);color(B);cone(0,8.9,0,2.3,2.8);color(D);box(0,.2,2.5,1.2,2.3,.5);color(G);glow(1);box(0,5,2.05,.8,1,.3);glow(0);move(0,9,2.4);tilt(PI/2);color(D);cyl(0,-.6,0,.25,1.4);spin(rnd(5,9));for(let i=0;i<4;i++){push();turn(i*PI/2);color(D);box(3,.6,0,6,.18,.2);color(shade(A,.25));box(3.6,.66,.75,4.4,.08,1.3);pop()}pop();lamp(x,y+3,z+4,10,G)}
let n=irnd(5,8);for(let i=0;i<n;i++){let a=i/n*TAU+rnd(-.2,.2),r=rnd(24,62);mill(cos(a)*r,sin(a)*r,rnd(.9,1.6));trail(0,8,cos(a)*r,sin(a)*r,2.4,D)}
let y=ground(0,8);color(D);for(let i=0;i<26;i++){let x=-26+i*2;if(abs(x)>3){let z=18+3*sin(i*.4);cyl(x,ground(x,z)-.2,z,.09,1.2);box(x+1,ground(x,z)+.6,z,2,.1,.08)}}start(0,34)"#,
    },
    Building {
        name: "Ring gate",
        program: r#"let y=max(ground(0,0),SEA+1.5),R=rnd(8,13);flatten(0,0,R+8,y);paint(0,0,R*.9,D);trail(0,4,0,70,4,D);push();move(0,y+R*.86,0);tilt(PI/2);color(A);ring(0,0,0,R,1.1);color(G);glow(1);ring(0,0,0,R-1.4,.16);glow(0);spin(1.5);color(B);for(let i=0;i<12;i++){let a=i/12*TAU;push();turn(a);box(R+1.6,-.5,0,.8,1,1.8,.6);pop()}pop();
for(let i=1;i<=6;i++)for(let s=-1;s<=1;s+=2){let z=8+i*8,x=s*5,g=max(ground(x,z),SEA);color(shade(A,rnd(-.15,.05)));box(x,g-.4,z,1.3,rnd(3.5,5),1.3,.7);color(G);glow(1);gem(x,g+5.4,z,.28,1);glow(0);if(i%2)lamp(x,g+5,z,9,G)}
for(let i=0;i<14;i++){color(shade(A,rnd(-.2,0)));bob(rnd(.4,1.2),rnd(4,8));let a=rnd(TAU),r=R+rnd(4,14);gem(cos(a)*r,y+rnd(4,20),sin(a)*r*.5,rnd(.4,1.4),rnd(1,3.5));bob(0)}lamp(0,y+R*.86,0,30,G);start(0,R+34)"#,
    },
    Building {
        name: "Broken temple",
        program: r#"let y=max(ground(0,0),SEA+2),L=irnd(6,9),w=9;flatten(0,0,L*4,y);for(let i=0;i<4;i++){color(shade(A,-.04*i));box(0,y-.6+i*.4,0,w*2+8-i*1.6,.4,L*5+8-i*1.6)}let f=y+1;
for(let i=0;i<=L;i++)for(let s=-1;s<=1;s+=2){let x=s*w*.8,z=(i-L/2)*5,h=chance(.68)?9:rnd(1.5,7);color(shade(A,rnd(-.1,.08)));cyl(x,f,z,1.15,.5);cyl(x,f+.5,z,.85,h,.86);if(h==9){box(x,f+9.4,z,2.4,.7,2.4);if(chance(.7))box(x,f+10.1,z+(i<L?2.5:-2.5),1.8,1.1,5)}else{push();move(x+s*rnd(2,6),y,z+rnd(-2,2));turn(rnd(TAU));tilt(PI/2);cyl(0,0,-.8,.8,rnd(2,5));pop()}}
color(A);box(0,f,-L*2.2,5,2,3,.9);color(G);glow(1);ball(0,f+4.6,-L*2.2,1.1);glow(0);lamp(0,f+4.6,-L*2.2,26,G);push();move(0,f+4.6,-L*2.2);tilt(.4);spin(7);color(B);ring(0,0,0,2.4,.12);pop();
for(let i=0;i<5;i++)for(let s=-1;s<=1;s+=2){let z=(i-2)*L;color(D);cyl(s*3,f,z,.3,1.1);color(G);glow(1);cone(s*3,f+1.1,z,.3,.9);glow(0);lamp(s*3,f+1.8,z,8,G)}start(0,L*2.5+22,0,0)"#,
    },
    Building {
        name: "Lighthouse",
        program: r#"let a=rnd(TAU),r=0;while(r<150&&ground(cos(a)*r,sin(a)*r)>SEA+1)r+=3;r=max(r-12,0);let x=cos(a)*r,z=sin(a)*r,y=max(ground(x,z),SEA+2.5);flatten(x,z,9,y);push();move(x,y-.5,z);for(let i=0;i<6;i++){color(i%2?B:A);cyl(0,i*4,0,lerp(4,2.7,i/6),4.05,.94)}color(D);cyl(0,24,0,4,.5);for(let i=0;i<12;i++){let b=i/12*TAU;cyl(cos(b)*3.7,24.5,sin(b)*3.7,.06,1.1)}color(G);glow(1);cyl(0,24.5,0,1.5,2.6);glow(0);color(B);cone(0,27.1,0,2.6,2.2);push();move(0,25.8,0);spin(4);color(G);glow(.5);solid(0);push();roll(-PI/2);cyl(0,1.4,0,.5,26,3);pop();push();roll(PI/2);cyl(0,1.4,0,.5,26,3);pop();pop();lamp(0,26,0,50,G);pop();
let c=cos(a),s=sin(a);color(D);for(let i=0;i<22;i++){let q=r+13+i*2;push();move(cos(a+.08)*q,SEA+1,sin(a+.08)*q);turn(-a);box(0,0,0,1.9,.2,3);if(i%3==0){cyl(0,-6,1.4,.14,7.4);cyl(0,-6,-1.4,.14,7.4)}if(i%6==5){color(G);glow(1);ball(0,1.7,1.4,.2);glow(0);lamp(0,1.7,1.4,7,G);color(D)}pop()}start(cos(a+.5)*(r-40),sin(a+.5)*(r-40),x,z)"#,
    },
    Building {
        name: "Great tree",
        program: r#"let y=max(ground(0,0),SEA+1.5),H=rnd(24,32);flatten(0,0,9,y);color(D);cyl(0,y-1,0,3.6,H*.55,.62);for(let i=0;i<8;i++){let a=i/8*TAU+rnd(-.2,.2);push();move(cos(a)*2.4,y-.6,sin(a)*2.4);turn(-a);roll(-1.15);cyl(0,0,0,.9,rnd(5,9),.15);pop()}
let t=[];for(let i=0;i<9;i++){let a=i*2.4,h=y+H*rnd(.36,.52),l=rnd(8,14);push();move(0,h,0);turn(-a);roll(-rnd(.75,1.05));cyl(0,0,0,1.1,l,.35);pop();t.push([cos(a)*l*.85,h+l*.6,sin(a)*l*.85])}t.push([0,y+H*.86,0]);
for(let [x,h,z] of t){color(shade(C,rnd(-.18,.12)));solid(0);ball(x,h,z,rnd(5,7.5),rnd(3.4,4.8));for(let k=0;k<4;k++){let a=rnd(TAU),r=rnd(2,5.5),d=rnd(4,9);color(D);cyl(x+cos(a)*r,h-d,z+sin(a)*r,.03,d);color(G);glow(1);ball(x+cos(a)*r,h-d-.3,z+sin(a)*r,.34);glow(0);if(k<2)lamp(x+cos(a)*r,h-d,z+sin(a)*r,11,G)}}solid(1);
for(let i=0;i<44;i++){let a=i*.32,r=lerp(5,3.9,i/44);push();move(cos(a)*r,y+i*.32,sin(a)*r);turn(-a);color(B);box(0,0,0,2.4,.2,1.3);pop()}color(B);cyl(0,y+14.2,0,7.4,.3);start(6,30)"#,
    },
    Building {
        name: "Balloon fleet",
        program: r#"let n=irnd(8,12);for(let i=0;i<n;i++){let a=i/n*TAU,r=rnd(18,75),x=cos(a)*r,z=sin(a)*r,s=rnd(.8,1.7),h=max(ground(x,z),SEA)+rnd(12,38),c=pick(B,G,shade(B,.3),mix(B,G,.5));push();bob(rnd(.6,1.6),rnd(6,11));move(x,h,z);grow(s);color(c);ball(0,8,0,4.2,4.8);cyl(0,2.6,0,1.1,2,2.6);color(shade(c,.45));for(let k=0;k<4;k++){push();move(0,8,0);turn(k*PI/4);tilt(PI/2);ring(0,0,0,4.36,.16);pop()}color(D);box(0,-.4,0,1.7,1.2,1.7,1.15);for(let k=0;k<4;k++)cyl(k%2?.7:-.7,.7,k<2?.7:-.7,.04,2.2);color(G);glow(1);cone(0,1.6,0,.3,1);glow(0);pop();lamp(x,h+2,z,16,G)}
let y=max(ground(0,0),SEA+1.2);flatten(0,0,9,y);color(D);cyl(0,y-.4,0,8,.6);for(let i=0;i<10;i++){let a=i/10*TAU;color(D);cyl(cos(a)*7.4,y,sin(a)*7.4,.09,2.2);color(G);glow(1);ball(cos(a)*7.4,y+2.4,sin(a)*7.4,.26);glow(0);if(i%2)lamp(cos(a)*7.4,y+2.4,sin(a)*7.4,8,G)}start(0,6,10,-60,26)"#,
    },
    Building {
        name: "Old bones",
        program: r#"let y=max(ground(0,0),SEA+.6),n=irnd(13,18);flatten(0,0,20,y);for(let i=0;i<n;i++){let t=i/(n-1),z=(t-.5)*n*3.1,R=lerp(3.5,8.5,sin(t*PI)),x=5*sin(t*3);color(shade(A,rnd(-.1,.06)));ball(x,y+R*1.55,z,1.1,.9);for(let s=-1;s<=1;s+=2){let px=x+s*.6,py=y+R*1.6;for(let k=0;k<7;k++){let a=k/6*2.5,l=R*.44;push();move(px,py,z);roll(-s*(1.05+a*.62));cyl(0,0,0,lerp(.55,.2,k/7),l*1.06,.86);pop();let b=1.05+a*.62;px+=s*sin(b)*l;py+=cos(b)*l}}}
push();move(5*sin(0)-1,y+2.4,-n*1.55-7);color(A);ball(0,0,0,4.4,2.8);box(0,-2,-5,5,2,7,.7);color(D);ball(2.9,.9,-1.6,1);ball(-2.9,.9,-1.6,1);color(G);glow(1);ball(3.1,.9,-1.9,.5);ball(-3.1,.9,-1.9,.5);pop();lamp(0,y+3,-n*1.5-9,18,G);for(let i=0;i<5;i++){let z=(i-2)*7;color(G);glow(.9);gem(rnd(-2,2),y-.2,z,.35,rnd(.8,1.8));glow(0);lamp(0,y+1,z,10,G)}start(12,n*1.6+16,0,0)"#,
    },
    Building {
        name: "Crystal field",
        program: r#"let y=max(ground(0,0),SEA+1),n=irnd(26,40);for(let i=0;i<n;i++){let a=i*2.4,r=6+i*1.7,x=cos(a)*r,z=sin(a)*r,g=max(ground(x,z),SEA-.5),k=irnd(3,6);for(let j=0;j<k;j++){push();move(x+rnd(-1.6,1.6),g-.8,z+rnd(-1.6,1.6));turn(rnd(TAU));tilt(rnd(0,.55));color(mix(B,G,rnd()));glow(rnd(.15,.75));gem(0,0,0,rnd(.4,1.3),rnd(3,11));glow(0);pop()}if(i%2)lamp(x,g+3,z,13,G)}
flatten(0,0,5,y);color(A);cyl(0,y-.3,0,4.5,.6);cyl(0,y+.3,0,3.2,.5);color(G);glow(1);bob(.5,6);spin(5);gem(0,y+3,0,1.7,6);spin(0);bob(0);glow(0);lamp(0,y+5,0,30,G);trail(0,4,0,60,3,D);start(0,42)"#,
    },
];

/// Every world's settings that a place leaves out are the defaults, which
/// is also what an unknown name would get.
fn row<'a>(place: &'a Place, name: &str) -> Option<&'a str> {
    place
        .settings
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| *v)
}

impl Place {
    /// A setting as the place gives it, before any drift.
    fn setting(&self, i: usize) -> i32 {
        let field = &FIELDS[i];
        crate::recipe::read_field(
            field,
            row(self, field.name).map_or(crate::recipe::Raw::Missing, crate::recipe::Raw::Text),
        )
    }

    fn plant_rows(&self) -> impl Iterator<Item = Plants> {
        self.plants
            .iter()
            .map(|&(kind, amount, size, a, b, place)| {
                Plants([
                    word(&crate::recipe::KINDS, kind),
                    amount,
                    size,
                    hex_color(a).unwrap_or(0),
                    hex_color(b).unwrap_or(0),
                    word(&crate::recipe::WHERE, place),
                ])
            })
    }

    /// The place as a recipe with nothing built on it.
    pub fn recipe(&self) -> Recipe {
        Recipe {
            name: self.name.into(),
            set: Settings(std::array::from_fn(|i| self.setting(i))),
            plants: self.plant_rows().collect(),
            program: String::new(),
            version: VERSION,
        }
    }
}

fn word(words: &[&str], w: &str) -> i32 {
    words.iter().position(|x| *x == w).unwrap_or(0) as i32
}

/// A gentle drift of a colour, so two worlds from one place still differ.
fn drift(color: i32, r: &mut Pcg, by: f64) -> i32 {
    let k = [r.range(-by, by), r.range(-by, by), r.range(-by, by)];
    let mut o = 0;
    for (i, k) in k.into_iter().enumerate() {
        let channel = f64::from((color >> (16 - 8 * i)) & 255);
        o = o * 256 + clamp(round(channel * (1.0 + k)), 0.0, 255.0) as i32;
    }
    o
}

/// The recipe a bare number stands for: one of the places, one of the
/// buildings, and both a little changed.
pub fn from_number(number: u32) -> Recipe {
    let mut r = stream(number, "recipe");
    let place = &PLACES[r.pick(PLACES.len())];
    let building = &BUILDINGS[r.pick(BUILDINGS.len())];
    let mut set = place.recipe().set;
    let whole = |v: f64, lo: f64, hi: f64| round(clamp(v, lo, hi)) as i32;
    set.0[at::RELIEF] = whole(set.f(at::RELIEF) * r.range(0.75, 1.3), 5.0, 120.0);
    set.0[at::SIZE] = whole(set.f(at::SIZE) + r.int(-16.0, 16.0), 0.0, 100.0);
    set.0[at::SUN_TURN] = r.int(0.0, 359.0) as i32;
    set.0[at::HAZE] = whole(set.f(at::HAZE) * r.range(0.7, 1.3), 0.0, 100.0);
    set.0[at::CLOUDS] = whole(set.f(at::CLOUDS) * r.range(0.6, 1.4), 0.0, 100.0);
    if set.0[at::SUN_HEIGHT] > 0 {
        set.0[at::SUN_HEIGHT] = whole(set.f(at::SUN_HEIGHT) * r.range(0.5, 1.4), 4.0, 80.0);
    }
    for (i, field) in FIELDS.iter().enumerate() {
        if matches!(field.kind, Kind::Color(_)) {
            let sky = matches!(i, at::SKY_TOP | at::SKY_LOW | at::SUN_COLOR);
            set.0[i] = drift(set.0[i], &mut r, if sky { 0.06 } else { 0.13 });
        }
    }
    let plants = place
        .plant_rows()
        .map(|Plants([kind, amount, size, a, b, where_])| {
            let amount = f64::from(amount) * r.range(0.6, 1.25);
            let size = f64::from(size) * r.range(0.85, 1.25);
            Plants([
                kind,
                whole(amount, 0.0, 100.0),
                whole(size, 10.0, 500.0),
                drift(a, &mut r, 0.14),
                drift(b, &mut r, 0.08),
                where_,
            ])
        })
        .collect();
    let mut palette = place.palette.iter().enumerate().map(|(i, c)| {
        let by = if i == 4 { 0.04 } else { 0.1 };
        format!("#{:06x}", drift(hex_color(c).unwrap_or(0), &mut r, by))
    });
    let mut next = || palette.next().unwrap_or_default();
    let program = format!(
        "let A=\"{}\",B=\"{}\",C=\"{}\",D=\"{}\",G=\"{}\";\n{}",
        next(),
        next(),
        next(),
        next(),
        next(),
        building.program
    );
    Recipe {
        name: crate::recipe::clean_name(&format!(
            "{}, {}",
            building.name,
            place.name.to_lowercase()
        )),
        set,
        plants,
        program,
        version: VERSION,
    }
}
