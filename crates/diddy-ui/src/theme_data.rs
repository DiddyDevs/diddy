use crate::theme_colors;

#[derive(Clone, Debug)]
pub struct ThemeDef {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    pub tokens: [u32; 65],
}

pub const THEMES: [ThemeDef; 15] = [
    ThemeDef {
        id: "diddy",
        name: diddy_i18n::t_mark!("Diddy"),
        dark: true,
        tokens: [
            0x201723, 0x2a1d2d, 0x432a43, 0x32263a, 0xefeaf2, 0x1a1820, 0x232029, 0x2c2831,
            0x2a2630, 0xefeaf2, 0x272429, 0x302c33, 0x3a353d, 0x3a363d, 0xefeaf2, 0xe5517c,
            0xea658b, 0xe85a84, 0xee7596, 0xffffff, 0x5a2640, 0x662d49, 0x723452, 0x823b5c,
            0xf6d4e2, 0xf2eef4, 0xe1dce5, 0xd5cfda, 0xc8c1ce, 0x1a1820, 0x3a353d, 0x454049,
            0x504a54, 0x5b555f, 0xefeaf2, 0x3ddc84, 0x52e093, 0x47de8b, 0x5ce39a, 0x0b3a20,
            0x1b5c3a, 0x1f6a43, 0x23784c, 0x278655, 0xcff5e0, 0xf0c060, 0xf2c873, 0xf1c46a,
            0xf4cf84, 0x3f2a08, 0x5e4318, 0x6a4c1c, 0x765520, 0x825e24, 0xf8e6c2, 0xf0606e,
            0xf27580, 0xf16b79, 0xf38691, 0x401018, 0x5e2530, 0x6a2a36, 0x76303d, 0x823644,
            0xf8d2d7,
        ],
    },
    ThemeDef {
        id: "light",
        name: diddy_i18n::t_mark!("Light"),
        dark: false,
        tokens: theme_colors::LIGHT,
    },
    ThemeDef {
        id: "silver",
        name: diddy_i18n::t_mark!("Silver"),
        dark: false,
        tokens: theme_colors::SILVER,
    },
    ThemeDef {
        id: "dark",
        name: diddy_i18n::t_mark!("Dark"),
        dark: true,
        tokens: theme_colors::DARK,
    },
    ThemeDef {
        id: "butter",
        name: diddy_i18n::t_mark!("Butter"),
        dark: true,
        tokens: theme_colors::BUTTER,
    },
    ThemeDef {
        id: "red",
        name: diddy_i18n::t_mark!("Red & Black"),
        dark: true,
        tokens: theme_colors::RED,
    },
    ThemeDef {
        id: "green",
        name: diddy_i18n::t_mark!("Green & Black"),
        dark: true,
        tokens: theme_colors::GREEN,
    },
    ThemeDef {
        id: "purple",
        name: diddy_i18n::t_mark!("Purple & Black"),
        dark: true,
        tokens: theme_colors::PURPLE,
    },
    ThemeDef {
        id: "amber",
        name: diddy_i18n::t_mark!("Amber & Black"),
        dark: true,
        tokens: theme_colors::AMBER,
    },
    ThemeDef {
        id: "daaark",
        name: diddy_i18n::t_mark!("DAAARK"),
        dark: true,
        tokens: theme_colors::DAAARK,
    },
    ThemeDef {
        id: "valentine",
        name: diddy_i18n::t_mark!("Valentine"),
        dark: false,
        tokens: theme_colors::VALENTINE,
    },
    ThemeDef {
        id: "easter",
        name: diddy_i18n::t_mark!("Easter"),
        dark: false,
        tokens: theme_colors::EASTER,
    },
    ThemeDef {
        id: "halloween",
        name: diddy_i18n::t_mark!("Halloween"),
        dark: true,
        tokens: [
            0x211628, 0x2b1d33, 0x3d2848, 0x33243c, 0xf4ecf7, 0x16111a, 0x1f1824, 0x28202e,
            0x2a2230, 0xf4ecf7, 0x251c2b, 0x2e2434, 0x382d3f, 0x3a3041, 0xf4ecf7, 0xff9033,
            0xff9c4a, 0xff9640, 0xffa85e, 0x1a0d04, 0x5a2e12, 0x663515, 0x723c18, 0x80441b,
            0xffdcc0, 0xf4ecf7, 0xe3dae7, 0xd7cddc, 0xcabfd0, 0x16111a, 0x382d3f, 0x43374a,
            0x4e4255, 0x594d60, 0xf4ecf7, 0x8be05a, 0x98e46d, 0x91e263, 0xa3e77d, 0x16300a,
            0x2e5418, 0x35601c, 0x3c6c20, 0x437824, 0xe0f7d2, 0xf0c060, 0xf2c873, 0xf1c46a,
            0xf4cf84, 0x3f2a08, 0x5e4318, 0x6a4c1c, 0x765520, 0x825e24, 0xf8e6c2, 0xf0606e,
            0xf27580, 0xf16b79, 0xf38691, 0x401018, 0x5e2530, 0x6a2a36, 0x76303d, 0x823644,
            0xf8d2d7,
        ],
    },
    ThemeDef {
        id: "christmas",
        name: diddy_i18n::t_mark!("Christmas"),
        dark: true,
        tokens: [
            0x261117, 0x311820, 0x4a1e2b, 0x3a2028, 0xf6ecee, 0x1b1214, 0x24191c, 0x2d2023,
            0x2e2226, 0xf6ecee, 0x2a1c20, 0x332428, 0x3d2d31, 0x3f2f33, 0xf6ecee, 0xdb3b57,
            0xe14f69, 0xde4560, 0xe6637a, 0xffffff, 0x5c1a2b, 0x682034, 0x74263c, 0x842d45,
            0xf8d5dc, 0xf6ecee, 0xe6dadd, 0xdacdd0, 0xcdbfc3, 0x1b1214, 0x3d2d31, 0x48373b,
            0x534246, 0x5e4d51, 0xf6ecee, 0x4cc27e, 0x5fc98c, 0x56c585, 0x6ecf97, 0x0b3a20,
            0x174a2e, 0x1b5535, 0x1f603c, 0x236b43, 0xcff2dd, 0xe9be62, 0xedc775, 0xebc26b,
            0xf0ce86, 0x3f2a08, 0x5e4318, 0x6a4c1c, 0x765520, 0x825e24, 0xf8e6c2, 0xf26d6d,
            0xf48080, 0xf37777, 0xf58f8f, 0x401010, 0x5e2525, 0x6a2a2a, 0x763030, 0x823636,
            0xf8d2d2,
        ],
    },
    ThemeDef {
        id: "newyear",
        name: diddy_i18n::t_mark!("New Year"),
        dark: true,
        tokens: [
            0x151b36, 0x1c2342, 0x28305a, 0x222a4a, 0xeef0fa, 0x0e1226, 0x151a30, 0x1c223a,
            0x1e2440, 0xeef0fa, 0x1a2040, 0x222849, 0x2b3253, 0x2d3456, 0xeef0fa, 0xf2c24e,
            0xf4cb66, 0xf3c75a, 0xf6d27c, 0x1a1406, 0x4d3d12, 0x594616, 0x654f19, 0x71591d,
            0xfbeac0, 0xeef0fa, 0xdcdfec, 0xd0d3e2, 0xc3c7d8, 0x0e1226, 0x2b3253, 0x363d5e,
            0x414869, 0x4c5374, 0xeef0fa, 0x4fd1a1, 0x64d7ad, 0x5ad4a7, 0x74dcb6, 0x0a3324,
            0x17513d, 0x1a5c45, 0x1d674d, 0x207255, 0xcdf4e6, 0xffa24d, 0xffae63, 0xffa858,
            0xffb978, 0x3f2208, 0x5e3a18, 0x6a421c, 0x764a20, 0x825224, 0xfbe0c6, 0xff6b7a,
            0xff7e8b, 0xff7583, 0xff919c, 0x40101a, 0x5e2531, 0x6a2a37, 0x76303e, 0x823645,
            0xf8d2d8,
        ],
    },
];

pub struct Glow {
    pub at: (f32, f32),
    pub radii: (f32, f32),
    pub color: u32,
    pub stops: &'static [(f32, f32)],
}

/// A small shape of an occasion theme's moving layer, drawn around the origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Heart {
        scale: f32,
    },
    /// A dot of `radius` px with a soft edge out to `edge` px.
    Dot {
        radius: f32,
        edge: f32,
    },
    /// A four-pointed star, `scale` px to the points.
    Star {
        scale: f32,
    },
    /// A 4 × 10 px confetti strip turned by `angle` degrees.
    Confetti {
        angle: f32,
    },
}

/// One layer of shapes: `shape` at `at` (px) in a `tile` px square that repeats across the
/// window.
pub struct ShapeLayer {
    pub tile: u32,
    pub at: (f32, f32),
    pub shape: Shape,
    pub color: u32,
    pub alpha: f32,
}

/// How the shapes move: snow, petals and confetti fall, hearts rise, Halloween's stars stand still.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Fall,
    Rise,
    Still,
}

/// What a theme shows behind the card and the space rail instead of its plain background
/// colour.
pub struct Backdrop {
    pub theme: &'static str,
    pub window: u32,
    pub glows: [Glow; 2],
    pub shapes: &'static [ShapeLayer],
    pub motion: Motion,
}

/// Glow around the top left corner, 60 % of the window wide and 55 % high.
const fn corner_glow(color: u32, alpha_stops: &'static [(f32, f32)]) -> Glow {
    Glow {
        at: (0., 0.),
        radii: (0.60, 0.55),
        color,
        stops: alpha_stops,
    }
}

/// Glow around the bottom right corner, 45 % of the window wide and 40 % high.
const fn far_glow(color: u32, alpha_stops: &'static [(f32, f32)]) -> Glow {
    Glow {
        at: (1., 1.),
        radii: (0.45, 0.40),
        color,
        stops: alpha_stops,
    }
}

const fn dot(tile: u32, at: (f32, f32), radius: f32, color: u32, alpha: f32) -> ShapeLayer {
    ShapeLayer {
        tile,
        at,
        shape: Shape::Dot {
            radius,
            edge: radius + 1.,
        },
        color,
        alpha,
    }
}

pub const BACKDROPS: [Backdrop; 6] = [
    Backdrop {
        theme: "diddy",
        window: 0x140916,
        glows: [
            corner_glow(0x872d50, &[(0., 0.62), (0.45, 0.22), (0.75, 0.)]),
            far_glow(0x872d50, &[(0., 0.30), (0.50, 0.10), (0.78, 0.)]),
        ],
        shapes: &[],
        motion: Motion::Still,
    },
    Backdrop {
        theme: "valentine",
        window: 0xf3dce5,
        glows: [
            corner_glow(0xff78a5, &[(0., 0.35), (0.75, 0.)]),
            far_glow(0xffaac3, &[(0., 0.35), (0.78, 0.)]),
        ],
        shapes: &[
            ShapeLayer {
                tile: 240,
                at: (53., 74.),
                shape: Shape::Heart { scale: 7. },
                color: 0xe0457a,
                alpha: 0.4,
            },
            ShapeLayer {
                tile: 180,
                at: (128., 115.),
                shape: Shape::Heart { scale: 5. },
                color: 0xe0457a,
                alpha: 0.3,
            },
            ShapeLayer {
                tile: 360,
                at: (166., 299.),
                shape: Shape::Heart { scale: 9. },
                color: 0xe0457a,
                alpha: 0.35,
            },
            ShapeLayer {
                tile: 120,
                at: (101., 20.),
                shape: Shape::Heart { scale: 4. },
                color: 0xe0457a,
                alpha: 0.25,
            },
        ],
        motion: Motion::Rise,
    },
    Backdrop {
        theme: "easter",
        window: 0xe3f0d6,
        glows: [
            corner_glow(0xffdc6e, &[(0., 0.40), (0.75, 0.)]),
            far_glow(0xbea0ff, &[(0., 0.35), (0.78, 0.)]),
        ],
        shapes: &[
            dot(240, (52.8, 74.4), 2.5, 0xf5c542, 0.7),
            dot(180, (127.8, 115.2), 2., 0xff8fb1, 0.6),
            dot(360, (165.6, 298.8), 3., 0x6fb8f5, 0.6),
            dot(120, (100.8, 20.4), 1.5, 0xb08cf5, 0.6),
        ],
        motion: Motion::Fall,
    },
    Backdrop {
        theme: "halloween",
        window: 0x0e0912,
        glows: [
            corner_glow(0x6e3296, &[(0., 0.50), (0.75, 0.)]),
            far_glow(0xff781e, &[(0., 0.28), (0.78, 0.)]),
        ],
        shapes: &[
            dot(240, (52.8, 74.4), 1.5, 0xffe9b8, 0.6),
            dot(180, (127.8, 115.2), 1., 0xffe9b8, 0.45),
            ShapeLayer {
                tile: 360,
                at: (166., 299.),
                shape: Shape::Star { scale: 5. },
                color: 0xffe9b8,
                alpha: 0.55,
            },
            dot(120, (100.8, 20.4), 1., 0xffe9b8, 0.35),
        ],
        motion: Motion::Still,
    },
    Backdrop {
        theme: "christmas",
        window: 0x12070a,
        glows: [
            corner_glow(0x961c34, &[(0., 0.60), (0.75, 0.)]),
            far_glow(0x185c38, &[(0., 0.34), (0.78, 0.)]),
        ],
        shapes: &[
            dot(240, (52.8, 74.4), 1.5, 0xffffff, 0.55),
            dot(180, (127.8, 115.2), 1., 0xffffff, 0.4),
            dot(360, (165.6, 298.8), 2., 0xffffff, 0.5),
            dot(120, (100.8, 20.4), 1., 0xffffff, 0.35),
        ],
        motion: Motion::Fall,
    },
    Backdrop {
        theme: "newyear",
        window: 0x070a18,
        glows: [
            corner_glow(0xf2c24e, &[(0., 0.22), (0.75, 0.)]),
            far_glow(0x3c50c8, &[(0., 0.35), (0.78, 0.)]),
        ],
        shapes: &[
            ShapeLayer {
                tile: 240,
                at: (53., 74.),
                shape: Shape::Confetti { angle: 20. },
                color: 0xffd66b,
                alpha: 0.7,
            },
            ShapeLayer {
                tile: 180,
                at: (128., 115.),
                shape: Shape::Confetti { angle: -35. },
                color: 0xff6fae,
                alpha: 0.7,
            },
            ShapeLayer {
                tile: 360,
                at: (166., 299.),
                shape: Shape::Confetti { angle: 60. },
                color: 0x6fe3ff,
                alpha: 0.7,
            },
            ShapeLayer {
                tile: 120,
                at: (101., 20.),
                shape: Shape::Confetti { angle: -10. },
                color: 0xffffff,
                alpha: 0.7,
            },
        ],
        motion: Motion::Fall,
    },
];

/// The backdrop of the theme with this id, if it has one.
pub fn backdrop(theme: &str) -> Option<&'static Backdrop> {
    BACKDROPS.iter().find(|backdrop| backdrop.theme == theme)
}
