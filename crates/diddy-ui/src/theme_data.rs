//! The previous client's themes: the 65 colour tokens of folds' contract (background, surface,
//! surface variant, primary, secondary, success, warning and critical, five or ten colours each),
//! read from the running web build of each theme (`cinny/src/colors.css.ts`). The order of the
//! tokens is that of the contract, see [`crate::theme::Tokens`].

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
        name: "Diddy",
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
        name: "Light",
        dark: false,
        tokens: [
            0xf2f2f2, 0xe5e5e5, 0xd9d9d9, 0xcccccc, 0x000000, 0xffffff, 0xf2f2f2, 0xe5e5e5,
            0xd9d9d9, 0x000000, 0xf2f2f2, 0xe5e5e5, 0xd9d9d9, 0xcccccc, 0x000000, 0x1858d5,
            0x164fc0, 0x144bb5, 0x1346aa, 0xffffff, 0xe8eefb, 0xdce6f9, 0xd1def7, 0xc5d5f5,
            0x113e95, 0x000000, 0x1a1a1a, 0x262626, 0x333333, 0xffffff, 0xd9d9d9, 0xcccccc,
            0xbfbfbf, 0xb2b2b2, 0x0d0d0d, 0x00844c, 0x007744, 0x007041, 0x006a3d, 0xffffff,
            0xe5f3ed, 0xd9ede4, 0xcce6db, 0xbfe0d2, 0x005c35, 0xa85400, 0x974c00, 0x8f4700,
            0x864300, 0xffffff, 0xf6eee5, 0xf2e5d9, 0xeeddcc, 0xe9d4bf, 0x763b00, 0xc40e0e,
            0xac0909, 0xa60c0c, 0x9c0b0b, 0xffffff, 0xf9e7e7, 0xf6dbdb, 0xf3cfcf, 0xf0c3c3,
            0x890a0a,
        ],
    },
    ThemeDef {
        id: "silver",
        name: "Silver",
        dark: false,
        tokens: [
            0xdedede, 0xd3d3d3, 0xc7c7c7, 0xbbbbbb, 0x000000, 0xeaeaea, 0xdedede, 0xd3d3d3,
            0xc7c7c7, 0x000000, 0xdedede, 0xd3d3d3, 0xc7c7c7, 0xbbbbbb, 0x000000, 0x1245a8,
            0x103e97, 0x0f3b8f, 0x0e3786, 0xffffff, 0xc4d0e9, 0xb8c7e5, 0xacbee1, 0xa0b5dc,
            0x0d3076, 0x000000, 0x171717, 0x232323, 0x2f2f2f, 0xeaeaea, 0xc7c7c7, 0xbbbbbb,
            0xafafaf, 0xa4a4a4, 0x0c0c0c, 0x017343, 0x01683c, 0x016239, 0x015c36, 0xffffff,
            0xbfdcd0, 0xb3d5c7, 0xa6cebd, 0x99c7b4, 0x01512f, 0x864300, 0x793c00, 0x723900,
            0x6b3600, 0xffffff, 0xe1d0bf, 0xdbc7b2, 0xd5bda6, 0xcfb499, 0x5e2f00, 0x9d0f0f,
            0x8d0e0e, 0x850d0d, 0x7e0c0c, 0xffffff, 0xe7c3c3, 0xe2b7b7, 0xddabab, 0xd89f9f,
            0x6e0b0b,
        ],
    },
    ThemeDef {
        id: "dark",
        name: "Dark",
        dark: true,
        tokens: [
            0x1a1a1a, 0x262626, 0x333333, 0x404040, 0xf2f2f2, 0x262626, 0x333333, 0x404040,
            0x4d4d4d, 0xf2f2f2, 0x333333, 0x404040, 0x4d4d4d, 0x595959, 0xf2f2f2, 0xbdb6ec,
            0xb2aae9, 0xada3e8, 0xa79de6, 0x2c2843, 0x413c65, 0x494370, 0x50497b, 0x575086,
            0xe3e1f7, 0xffffff, 0xe5e5e5, 0xd9d9d9, 0xcccccc, 0x1a1a1a, 0x404040, 0x4d4d4d,
            0x595959, 0x666666, 0xf2f2f2, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "butter",
        name: "Butter",
        dark: true,
        tokens: [
            0x1a1916, 0x262621, 0x33322c, 0x403f38, 0xfffbde, 0x262621, 0x33322c, 0x403f38,
            0x4d4b43, 0xfffbde, 0x33322c, 0x403f38, 0x4d4b43, 0x59584e, 0xfffbde, 0xbdb6ec,
            0xb2aae9, 0xada3e8, 0xa79de6, 0x2c2843, 0x413c65, 0x494370, 0x50497b, 0x575086,
            0xe3e1f7, 0xfffbde, 0xe5e2c8, 0xd9d5bd, 0xccc9b2, 0x1a1916, 0x403f38, 0x4d4b43,
            0x59584e, 0x666459, 0xf2eed3, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "red",
        name: "Red & Black",
        dark: true,
        tokens: [
            0x140909, 0x221818, 0x2e2424, 0x352b2b, 0xf7e9e9, 0x241a1a, 0x312828, 0x3c3333,
            0x433a3a, 0xf7e9e9, 0x332929, 0x3f3636, 0x494141, 0x504747, 0xf7e9e9, 0xff4d5a,
            0xeb4753, 0xe0444f, 0xd6414c, 0xffffff, 0x5b1d21, 0x662125, 0x722429, 0x7e282d,
            0xffcace, 0xf7e9e9, 0xded2d2, 0xd2c6c6, 0xc6baba, 0x140909, 0x433a3a, 0x4e4646,
            0x585050, 0x5d5656, 0xf7e9e9, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "green",
        name: "Green & Black",
        dark: true,
        tokens: [
            0x07120c, 0x16201b, 0x222c27, 0x2a332e, 0xe8f6ee, 0x18231d, 0x26302b, 0x313b36,
            0x38423d, 0xe8f6ee, 0x27312c, 0x343d39, 0x3f4843, 0x454e4a, 0xe8f6ee, 0x42e08c,
            0x3dce81, 0x3ac57b, 0x37bc76, 0x141414, 0x195032, 0x1c5a39, 0x1f643f, 0x226f46,
            0xc6f6dd, 0xe8f6ee, 0xd1ddd6, 0xc5d1ca, 0xbac5be, 0x07120c, 0x39413d, 0x454c49,
            0x4f5652, 0x555c58, 0xe8f6ee, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "purple",
        name: "Purple & Black",
        dark: true,
        tokens: [
            0x0f0818, 0x1d1726, 0x292331, 0x312b38, 0xefe8f9, 0x201928, 0x2d2735, 0x393240,
            0x3f3946, 0xefe8f9, 0x2e2836, 0x3b3542, 0x45404c, 0x4b4652, 0xefe8f9, 0xb26bff,
            0xa462eb, 0x9d5ee0, 0x965ad6, 0xffffff, 0x40265d, 0x482b69, 0x503074, 0x583580,
            0xe8d3ff, 0xefe8f9, 0xd7d1e0, 0xcbc5d4, 0xbfbac7, 0x0f0818, 0x3f3946, 0x4b4551,
            0x544f5a, 0x5a5560, 0xefe8f9, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "amber",
        name: "Amber & Black",
        dark: true,
        tokens: [
            0x130c03, 0x211b12, 0x2d271f, 0x342e26, 0xfbefd9, 0x241d15, 0x312b23, 0x3c362f,
            0x433d36, 0xfbefd9, 0x322c24, 0x3e3931, 0x49433c, 0x4f4a43, 0xfbefd9, 0xffa726,
            0xeb9a23, 0xe09321, 0xd68c20, 0x141414, 0x5a3b0e, 0x66420f, 0x714a11, 0x7d5213,
            0xffe5be, 0xfbefd9, 0xe2d7c3, 0xd5cbb8, 0xc9bfae, 0x130c03, 0x423d35, 0x4d4941,
            0x57524b, 0x5c5851, 0xfbefd9, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "daaark",
        name: "DAAARK",
        dark: true,
        tokens: [
            0x111111, 0x1a1a1a, 0x222222, 0x262626, 0xf5f5f5, 0x000000, 0x0b0b0b, 0x141414,
            0x1f1f1f, 0xf5f5f5, 0x111111, 0x1a1a1a, 0x222222, 0x2a2a2a, 0xf5f5f5, 0x346bf1,
            0x2f61db, 0x2b59c9, 0x2852b8, 0xffffff, 0x0d1a3a, 0x112149, 0x152858, 0x1a3068,
            0xc5d5fb, 0xf5f5f5, 0xdcdcdc, 0xd0d0d0, 0xc4c4c4, 0x000000, 0x0b0b0b, 0x141414,
            0x1c1c1c, 0x262626, 0xf5f5f5, 0x85e0ba, 0x70dbaf, 0x66d9a9, 0x5cd6a3, 0x0f3d2a,
            0x175c3f, 0x1a6646, 0x1c704d, 0x1f7a54, 0xccf2e2, 0xe3ba91, 0xdfaf7e, 0xdda975,
            0xdaa36c, 0x3f2a15, 0x5e3f20, 0x694624, 0x734d27, 0x7d542b, 0xf3e2d1, 0xe69d9d,
            0xe28d8d, 0xe08585, 0xde7d7d, 0x401c1c, 0x602929, 0x6b2e2e, 0x763333, 0x803737,
            0xf5d6d6,
        ],
    },
    ThemeDef {
        id: "valentine",
        name: "Valentine",
        dark: false,
        tokens: [
            0xf6e3ea, 0xf0d6e0, 0xe9c8d5, 0xe2baca, 0x2a0f1a, 0xfff7fa, 0xf9ecf1, 0xf3e0e8,
            0xead3dd, 0x2a0f1a, 0xf8e8ee, 0xf2dce5, 0xecd0db, 0xe4c3d1, 0x2a0f1a, 0xc2185b,
            0xad1551, 0xa3144c, 0x991248, 0xffffff, 0xf5c6d8, 0xf1b8ce, 0xedaac4, 0xe89cba,
            0x6b0c32, 0x2a0f1a, 0x3b1a27, 0x4a2533, 0x583040, 0xfff7fa, 0xebcfdb, 0xe4c1d0,
            0xddb3c5, 0xd6a6ba, 0x2a0f1a, 0x017343, 0x01683c, 0x016239, 0x015c36, 0xffffff,
            0xbfdcd0, 0xb3d5c7, 0xa6cebd, 0x99c7b4, 0x01512f, 0x864300, 0x793c00, 0x723900,
            0x6b3600, 0xffffff, 0xe1d0bf, 0xdbc7b2, 0xd5bda6, 0xcfb499, 0x5e2f00, 0x9d0f0f,
            0x8d0e0e, 0x850d0d, 0x7e0c0c, 0xffffff, 0xe7c3c3, 0xe2b7b7, 0xddabab, 0xd89f9f,
            0x6e0b0b,
        ],
    },
    ThemeDef {
        id: "easter",
        name: "Easter",
        dark: false,
        tokens: [
            0xe9f4df, 0xdfeed2, 0xd4e7c4, 0xc9e0b6, 0x14240f, 0xfbfdf6, 0xf2f8ea, 0xe8f2dd,
            0xdeebd0, 0x14240f, 0xf1f7e8, 0xe7f1db, 0xddebce, 0xd3e5c1, 0x14240f, 0x6a3fc8,
            0x5e38b3, 0x5935a9, 0x53319f, 0xffffff, 0xe2d6fa, 0xd8c9f7, 0xcebcf4, 0xc4aff1,
            0x3a1f80, 0x14240f, 0x21341b, 0x2c4026, 0x374c31, 0xfbfdf6, 0xd4e7c4, 0xc9e0b6,
            0xbed9a8, 0xb3d29b, 0x14240f, 0x017343, 0x01683c, 0x016239, 0x015c36, 0xffffff,
            0xbfdcd0, 0xb3d5c7, 0xa6cebd, 0x99c7b4, 0x01512f, 0x864300, 0x793c00, 0x723900,
            0x6b3600, 0xffffff, 0xe1d0bf, 0xdbc7b2, 0xd5bda6, 0xcfb499, 0x5e2f00, 0x9d0f0f,
            0x8d0e0e, 0x850d0d, 0x7e0c0c, 0xffffff, 0xe7c3c3, 0xe2b7b7, 0xddabab, 0xd89f9f,
            0x6e0b0b,
        ],
    },
    ThemeDef {
        id: "halloween",
        name: "Halloween",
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
        name: "Christmas",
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
        name: "New Year",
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

/// One soft radial glow behind the window: an ellipse around `at` (fractions of the window's
/// width and height, `(0, 0)` is the top left corner) with radii `radii` (fractions of the width
/// and height), filled with `color` at the alphas of `stops` (offset along the radius, alpha),
/// transparent after the last one. The previous client's `radial-gradient(ellipse …)`.
pub struct Glow {
    pub at: (f32, f32),
    pub radii: (f32, f32),
    pub color: u32,
    pub stops: &'static [(f32, f32)],
}

/// A small shape of an occasion theme's moving layer, drawn around the origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// The previous client's heart path, `scale` px from the centre to the tips.
    Heart { scale: f32 },
    /// A dot of `radius` px with a soft edge out to `edge` px.
    Dot { radius: f32, edge: f32 },
    /// A four-pointed star, `scale` px to the points.
    Star { scale: f32 },
    /// A 4 × 10 px confetti strip turned by `angle` degrees.
    Confetti { angle: f32 },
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
/// colour (`cinny/src/index.css`, `body.<theme>-theme`).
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

/// A dot layer. The occasion themes put their four layers at 22 % 31 % of a 240 px tile,
/// 71 % 64 % of 180 px, 46 % 83 % of 360 px and 84 % 17 % of 120 px (whole pixels where the
/// previous client drew SVG shapes).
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
