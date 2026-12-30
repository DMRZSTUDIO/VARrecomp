use eframe::egui::Color32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Theme {
    #[default]
    Original,
    Classic,
    Modern,
    Premium,
}

impl Theme {
    pub const ALL: [Self; 4] = [Self::Original, Self::Classic, Self::Modern, Self::Premium];

    pub fn from_code(code: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|theme| theme.code() == code)
            .unwrap_or_default()
    }
    pub const fn code(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Classic => "classic",
            Self::Modern => "modern",
            Self::Premium => "premium",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Original => "VARrecomp Original",
            Self::Classic => "DMRZ Classic",
            Self::Modern => "DMRZ Modern",
            Self::Premium => "DMRZ Premium",
        }
    }
    pub(crate) const fn palette(self) -> &'static Palette {
        match self {
            Self::Original => &ORIGINAL,
            Self::Classic => &CLASSIC,
            Self::Modern => &MODERN,
            Self::Premium => &PREMIUM,
        }
    }
}

pub(crate) struct Palette {
    pub background: Color32,
    pub surface: Color32,
    pub stripe: Color32,
    pub input: Color32,
    pub raised: Color32,
    pub hovered: Color32,
    pub active: Color32,
    pub selection: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub gold: Color32,
    pub primary: Color32,
    // The progress label crosses both the filled and unfilled parts of the bar.
    pub progress: Color32,
    pub on_primary: Color32,
    pub head: Color32,
    pub tab: Color32,
    pub tag: Color32,
    pub bar: Color32,
    pub rail: Color32,
    pub used: Color32,
    pub panel: Color32,
    pub radius: u8,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub growth: Color32,
    pub free: Color32,
    pub eta: Color32,
    pub primary_hover: Color32,
    pub primary_active: Color32,
}

const fn rgb(color: u32) -> Color32 {
    Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}
const ORIGINAL: Palette = Palette {
    background: rgb(0x1d1826),
    surface: rgb(0x272031),
    stripe: rgb(0x2c2436),
    input: rgb(0x17131f),
    raised: rgb(0x33283f),
    hovered: rgb(0x3c2e49),
    active: rgb(0x533d66),
    selection: rgb(0x47366d),
    border: rgb(0x5d4b70),
    text: rgb(0xeee8f5),
    muted: rgb(0xb9acc8),
    accent: rgb(0xc7aff0),
    gold: rgb(0xd5b47a),
    primary: rgb(0x644885),
    progress: rgb(0x644885),
    on_primary: rgb(0xeee8f5),
    head: rgb(0x33283f),
    tab: rgb(0xc7aff0),
    tag: rgb(0xc7aff0),
    bar: rgb(0x6eb5ff),
    rail: rgb(0xa8a5b5),
    used: rgb(0x6eb5ff),
    panel: rgb(0x1d1826),
    radius: 6,
    success: rgb(0x91cba7),
    warning: rgb(0xedc477),
    error: rgb(0xf19aa6),
    growth: rgb(0xffa957),
    free: rgb(0xa8a5b5),
    eta: rgb(0xc7aff0),
    primary_hover: rgb(0x76579b),
    primary_active: rgb(0x51376d),
};

const CLASSIC: Palette = Palette {
    background: rgb(0x181212),
    surface: rgb(0x221919),
    stripe: rgb(0x241c1b),
    input: rgb(0x110e0d),
    raised: rgb(0x342625),
    hovered: rgb(0x483331),
    active: rgb(0x5c3835),
    selection: rgb(0x50282d),
    border: rgb(0x60433c),
    text: rgb(0xfbf7e9),
    muted: rgb(0xcfbdb3),
    accent: rgb(0xff9c97),
    gold: rgb(0xe1b481),
    primary: rgb(0x93323b),
    progress: rgb(0x93323b),
    on_primary: rgb(0xfffaf0),
    head: rgb(0x3e2f2b),
    tab: rgb(0xec3c4b),
    tag: rgb(0xef4653),
    bar: rgb(0xb69075),
    rail: rgb(0x51403c),
    used: rgb(0xe6bc9e),
    panel: rgb(0x211715),
    radius: 4,
    success: rgb(0xa8cfa7),
    warning: rgb(0xffbf79),
    error: rgb(0xf19aa6),
    growth: rgb(0xffb36b),
    free: rgb(0xcfbdb3),
    eta: rgb(0xcfbdb3),
    primary_hover: rgb(0xa33c48),
    primary_active: rgb(0x782c34),
};

const MODERN: Palette = Palette {
    background: rgb(0x191b1f),
    surface: rgb(0x22252a),
    stripe: rgb(0x23262b),
    input: rgb(0x131519),
    raised: rgb(0x2c2f35),
    hovered: rgb(0x3e4247),
    active: rgb(0x464c55),
    selection: rgb(0x343e4c),
    border: rgb(0x494d56),
    text: rgb(0xf8f6ef),
    muted: rgb(0xb7c0cd),
    accent: rgb(0xe5e6eb),
    gold: rgb(0xe7d5b2),
    primary: rgb(0xeeeae1),
    progress: rgb(0x3c556c),
    on_primary: rgb(0x17191e),
    head: rgb(0x30343b),
    tab: rgb(0xf03e50),
    tag: rgb(0xed4455),
    bar: rgb(0x809db1),
    rail: rgb(0x38414c),
    used: rgb(0xb7d5eb),
    panel: rgb(0x141518),
    radius: 5,
    success: rgb(0x85d6b6),
    warning: rgb(0xffbf79),
    error: rgb(0xf19aa6),
    growth: rgb(0xffb36b),
    free: rgb(0xb7c0cd),
    eta: rgb(0xb7c0cd),
    primary_hover: rgb(0xfbf7f0),
    primary_active: rgb(0xd3cfc6),
};

const PREMIUM: Palette = Palette {
    background: rgb(0x161412),
    surface: rgb(0x1d1a17),
    stripe: rgb(0x211f1b),
    input: rgb(0x100f0e),
    raised: rgb(0x2c2823),
    hovered: rgb(0x443b32),
    active: rgb(0x524634),
    selection: rgb(0x4a3a28),
    border: rgb(0x564837),
    text: rgb(0xfcf6e8),
    muted: rgb(0xd2c7b4),
    accent: rgb(0xedce95),
    gold: rgb(0xedd1a0),
    primary: rgb(0xe6c588),
    progress: rgb(0x745428),
    on_primary: rgb(0x231b13),
    head: rgb(0x352d24),
    tab: rgb(0xe8c589),
    tag: rgb(0xe6444e),
    bar: rgb(0xc6a370),
    rail: rgb(0x534636),
    used: rgb(0xe5c696),
    panel: rgb(0x201b16),
    radius: 3,
    success: rgb(0xa8cfa7),
    warning: rgb(0xffbf79),
    error: rgb(0xf19aa6),
    growth: rgb(0xffb36b),
    free: rgb(0xd2c7b4),
    eta: rgb(0xd2c7b4),
    primary_hover: rgb(0xf3d49e),
    primary_active: rgb(0xd9b477),
};
