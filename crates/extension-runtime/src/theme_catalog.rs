use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KoshThemeSpec {
    pub id: String,
    pub name: String,
    pub author: String,
    pub is_dark: bool,
    pub bg_base: String,
    pub bg_sidebar: String,
    pub bg_surface: String,
    pub bg_elevated: String,
    pub bg_header: String,
    pub bg_row_alt: String,
    pub border: String,
    pub accent: String,
    pub accent_muted: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub text_muted: String,
    pub selection_bg: String,
    pub selection_border: String,
    pub modified_cell_bg: String,
    pub deleted_row_bg: String,
    pub inserted_row_bg: String,
    pub null_badge_bg: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
}

impl KoshThemeSpec {
    pub fn canonical_id(id: &str) -> &str {
        match id {
            "vscode-modern-dark" => "modern-dark",
            "dbsutra-darcula" => "darcula",
            "islands-dark" => "midnight-slate",
            "one-dark-pro" => "one-dark",
            "dracula-vivid" => "dracula",
            "nord-frost" => "nord",
            "high-contrast" => "high-contrast-dark",
            "high-contrast-amber" => "warm-amber-night",
            "vscode-modern-light" | "jetbrains-intellij-light" => "modern-light",
            "dbeaver-light" | "github-light" => "daylight-crisp",
            "solarized-cream-light" => "solarized-light",
            other => other,
        }
    }

    pub fn situation_hint(&self) -> &'static str {
        match Self::canonical_id(&self.id) {
            "modern-dark" => "IPS / Balanced",
            "true-black-oled" => "OLED · Pitch Black",
            "obsidian-dim" => "Dark Room · Low Glare",
            "darcula" => "Classic Warm Dark",
            "midnight-slate" => "Cool Slate Dark",
            "one-dark" => "Balanced Syntax",
            "dracula" => "Vivid Contrast",
            "tokyo-night" => "Indigo Night",
            "catppuccin-mocha" => "Warm Pastel Dark",
            "nord" => "Arctic Eye-Soft",
            "warm-amber-night" => "Evening · Low Blue",
            "high-contrast-dark" => "Bright Room / AAA",
            "modern-light" => "Everyday Daylight",
            "daylight-crisp" => "Direct Sun / Glossy",
            "paper-soft" => "Warm Paper · Eye Care",
            "studio-neutral-light" => "P3 / Matte Soft White",
            "solarized-light" => "Warm Parchment",
            "catppuccin-latte" => "Balanced Pastel Light",
            "high-contrast-light" => "Projector / TN AAA",
            _ if self.is_dark => "Custom Dark",
            _ => "Custom Light",
        }
    }

    pub fn builtins() -> Vec<Self> {
        vec![
            // Dark displays (standard, OLED, dim-room, warm low-blue, high contrast)
            Self::modern_dark(),
            Self::true_black_oled(),
            Self::obsidian_dim(),
            Self::darcula(),
            Self::midnight_slate(),
            Self::one_dark(),
            Self::dracula(),
            Self::tokyo_night(),
            Self::catppuccin_mocha(),
            Self::nord(),
            Self::warm_amber_night(),
            Self::high_contrast_dark(),
            // Light displays (daylight glare-cut, warm eye-care, studio neutral, high contrast)
            Self::modern_light(),
            Self::daylight_crisp(),
            Self::paper_soft(),
            Self::studio_neutral_light(),
            Self::solarized_light(),
            Self::catppuccin_latte(),
            Self::high_contrast_light(),
        ]
    }

    pub fn modern_dark() -> Self {
        Self {
            id: "modern-dark".into(),
            name: "Modern Dark".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#1E1F24".into(),
            bg_sidebar: "#17181C".into(),
            bg_surface: "#24262C".into(),
            bg_elevated: "#2D3038".into(),
            bg_header: "#191A1F".into(),
            bg_row_alt: "#212329".into(),
            border: "#343742".into(),
            accent: "#3B82F6".into(),
            accent_muted: "#1E3A5F".into(),
            text_primary: "#ECEFF4".into(),
            text_secondary: "#C4C9D4".into(),
            text_muted: "#8B93A4".into(),
            selection_bg: "#1D3B6B".into(),
            selection_border: "#60A5FA".into(),
            modified_cell_bg: "#423318".into(),
            deleted_row_bg: "#462026".into(),
            inserted_row_bg: "#1B3A29".into(),
            null_badge_bg: "#2D313B".into(),
            success: "#3FB950".into(),
            warning: "#E2A83B".into(),
            danger: "#F85149".into(),
        }
    }

    pub fn true_black_oled() -> Self {
        Self {
            id: "true-black-oled".into(),
            name: "True Black (OLED)".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#000000".into(),
            bg_sidebar: "#000000".into(),
            bg_surface: "#080A0F".into(),
            bg_elevated: "#12161F".into(),
            bg_header: "#05070B".into(),
            bg_row_alt: "#000000".into(),
            border: "#2A313D".into(),
            accent: "#4EA1FF".into(),
            accent_muted: "#13294B".into(),
            text_primary: "#F4F7FC".into(),
            text_secondary: "#C9D2E0".into(),
            text_muted: "#8F9BB0".into(),
            selection_bg: "#15325B".into(),
            selection_border: "#6CB6FF".into(),
            modified_cell_bg: "#3B2B0C".into(),
            deleted_row_bg: "#3F1218".into(),
            inserted_row_bg: "#0F311D".into(),
            null_badge_bg: "#161B24".into(),
            success: "#34D399".into(),
            warning: "#FBBF24".into(),
            danger: "#FB7185".into(),
        }
    }

    pub fn obsidian_dim() -> Self {
        Self {
            id: "obsidian-dim".into(),
            name: "Obsidian Dim Room".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#0D0F14".into(),
            bg_sidebar: "#0A0C10".into(),
            bg_surface: "#141720".into(),
            bg_elevated: "#1D212E".into(),
            bg_header: "#10131A".into(),
            bg_row_alt: "#11141C".into(),
            border: "#272D3C".into(),
            accent: "#5B9CFF".into(),
            accent_muted: "#1D3153".into(),
            text_primary: "#DEE4EF".into(),
            text_secondary: "#AEB7C8".into(),
            text_muted: "#768196".into(),
            selection_bg: "#1E3A63".into(),
            selection_border: "#78B0FF".into(),
            modified_cell_bg: "#382B14".into(),
            deleted_row_bg: "#3D1920".into(),
            inserted_row_bg: "#153324".into(),
            null_badge_bg: "#1E2432".into(),
            success: "#4ADE80".into(),
            warning: "#F5B841".into(),
            danger: "#F87171".into(),
        }
    }

    pub fn darcula() -> Self {
        Self {
            id: "darcula".into(),
            name: "Darcula Dark".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#1E1F22".into(),
            bg_sidebar: "#2B2D30".into(),
            bg_surface: "#25262A".into(),
            bg_elevated: "#303237".into(),
            bg_header: "#26282C".into(),
            bg_row_alt: "#232428".into(),
            border: "#393B40".into(),
            accent: "#3574F0".into(),
            accent_muted: "#263859".into(),
            text_primary: "#DFE1E5".into(),
            text_secondary: "#BCBEC4".into(),
            text_muted: "#7D828C".into(),
            selection_bg: "#214283".into(),
            selection_border: "#548AF7".into(),
            modified_cell_bg: "#423318".into(),
            deleted_row_bg: "#472024".into(),
            inserted_row_bg: "#1D3C27".into(),
            null_badge_bg: "#32343A".into(),
            success: "#57965C".into(),
            warning: "#E0A84B".into(),
            danger: "#DB5860".into(),
        }
    }

    pub fn midnight_slate() -> Self {
        Self {
            id: "midnight-slate".into(),
            name: "Midnight Slate".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#14161A".into(),
            bg_sidebar: "#191B20".into(),
            bg_surface: "#1C1F25".into(),
            bg_elevated: "#252931".into(),
            bg_header: "#191C22".into(),
            bg_row_alt: "#181A1F".into(),
            border: "#2E333E".into(),
            accent: "#4C8DF6".into(),
            accent_muted: "#223454".into(),
            text_primary: "#E6E8EC".into(),
            text_secondary: "#B4B8C2".into(),
            text_muted: "#7A8291".into(),
            selection_bg: "#234073".into(),
            selection_border: "#639BFF".into(),
            modified_cell_bg: "#3E2F15".into(),
            deleted_row_bg: "#421D21".into(),
            inserted_row_bg: "#193823".into(),
            null_badge_bg: "#272A31".into(),
            success: "#4ADE80".into(),
            warning: "#FBBF24".into(),
            danger: "#F87171".into(),
        }
    }

    pub fn one_dark() -> Self {
        Self {
            id: "one-dark".into(),
            name: "One Dark".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#282C34".into(),
            bg_sidebar: "#21252B".into(),
            bg_surface: "#2C313C".into(),
            bg_elevated: "#333842".into(),
            bg_header: "#1E2228".into(),
            bg_row_alt: "#2B303B".into(),
            border: "#3B404C".into(),
            accent: "#61AFEF".into(),
            accent_muted: "#263B52".into(),
            text_primary: "#DCDFE4".into(),
            text_secondary: "#ABB2BF".into(),
            text_muted: "#7D8596".into(),
            selection_bg: "#2C486B".into(),
            selection_border: "#61AFEF".into(),
            modified_cell_bg: "#423922".into(),
            deleted_row_bg: "#47272C".into(),
            inserted_row_bg: "#243C2E".into(),
            null_badge_bg: "#353B45".into(),
            success: "#98C379".into(),
            warning: "#E5C07B".into(),
            danger: "#E06C75".into(),
        }
    }

    pub fn dracula() -> Self {
        Self {
            id: "dracula".into(),
            name: "Dracula".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#282A36".into(),
            bg_sidebar: "#21222C".into(),
            bg_surface: "#2E303E".into(),
            bg_elevated: "#383B4D".into(),
            bg_header: "#242631".into(),
            bg_row_alt: "#2C2E3C".into(),
            border: "#44475A".into(),
            accent: "#BD93F9".into(),
            accent_muted: "#3C3159".into(),
            text_primary: "#F8F8F2".into(),
            text_secondary: "#CBD0E3".into(),
            text_muted: "#8E99BC".into(),
            selection_bg: "#44475A".into(),
            selection_border: "#BD93F9".into(),
            modified_cell_bg: "#443B22".into(),
            deleted_row_bg: "#4B2630".into(),
            inserted_row_bg: "#234332".into(),
            null_badge_bg: "#3B3E50".into(),
            success: "#50FA7B".into(),
            warning: "#F1FA8C".into(),
            danger: "#FF5555".into(),
        }
    }

    pub fn tokyo_night() -> Self {
        Self {
            id: "tokyo-night".into(),
            name: "Tokyo Night".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#1A1B26".into(),
            bg_sidebar: "#16161E".into(),
            bg_surface: "#1F2335".into(),
            bg_elevated: "#292E42".into(),
            bg_header: "#1F2335".into(),
            bg_row_alt: "#1D202F".into(),
            border: "#343B54".into(),
            accent: "#7AA2F7".into(),
            accent_muted: "#283457".into(),
            text_primary: "#C8D3F5".into(),
            text_secondary: "#A9B1D6".into(),
            text_muted: "#737AA2".into(),
            selection_bg: "#2E3C64".into(),
            selection_border: "#7AA2F7".into(),
            modified_cell_bg: "#3B3120".into(),
            deleted_row_bg: "#3E222B".into(),
            inserted_row_bg: "#1E3A2F".into(),
            null_badge_bg: "#24283B".into(),
            success: "#9ECE6A".into(),
            warning: "#E0AF68".into(),
            danger: "#F7768E".into(),
        }
    }

    pub fn catppuccin_mocha() -> Self {
        Self {
            id: "catppuccin-mocha".into(),
            name: "Catppuccin Mocha".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#1E1E2E".into(),
            bg_sidebar: "#181825".into(),
            bg_surface: "#242437".into(),
            bg_elevated: "#313244".into(),
            bg_header: "#232334".into(),
            bg_row_alt: "#212133".into(),
            border: "#45475A".into(),
            accent: "#89B4FA".into(),
            accent_muted: "#2A3654".into(),
            text_primary: "#CDD6F4".into(),
            text_secondary: "#BAC2DE".into(),
            text_muted: "#878CA6".into(),
            selection_bg: "#31426A".into(),
            selection_border: "#89B4FA".into(),
            modified_cell_bg: "#3F3524".into(),
            deleted_row_bg: "#422430".into(),
            inserted_row_bg: "#213A30".into(),
            null_badge_bg: "#313244".into(),
            success: "#A6E3A1".into(),
            warning: "#F9E2AF".into(),
            danger: "#F38BA8".into(),
        }
    }

    pub fn nord() -> Self {
        Self {
            id: "nord".into(),
            name: "Nord Arctic".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#2E3440".into(),
            bg_sidebar: "#272C36".into(),
            bg_surface: "#3B4252".into(),
            bg_elevated: "#434C5E".into(),
            bg_header: "#353C4A".into(),
            bg_row_alt: "#323846".into(),
            border: "#4C566A".into(),
            accent: "#88C0D0".into(),
            accent_muted: "#324956".into(),
            text_primary: "#ECEFF4".into(),
            text_secondary: "#D8DEE9".into(),
            text_muted: "#9AA7BD".into(),
            selection_bg: "#3C5368".into(),
            selection_border: "#88C0D0".into(),
            modified_cell_bg: "#4A412C".into(),
            deleted_row_bg: "#4D2C32".into(),
            inserted_row_bg: "#2C4538".into(),
            null_badge_bg: "#434C5E".into(),
            success: "#A3BE8C".into(),
            warning: "#EBCB8B".into(),
            danger: "#BF616A".into(),
        }
    }

    pub fn warm_amber_night() -> Self {
        Self {
            id: "warm-amber-night".into(),
            name: "Warm Night (Low Blue)".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#100D09".into(),
            bg_sidebar: "#0B0906".into(),
            bg_surface: "#18140E".into(),
            bg_elevated: "#241E15".into(),
            bg_header: "#14100B".into(),
            bg_row_alt: "#15110C".into(),
            border: "#3D3222".into(),
            accent: "#FFA928".into(),
            accent_muted: "#422E10".into(),
            text_primary: "#F5E7CE".into(),
            text_secondary: "#D7C3A1".into(),
            text_muted: "#9E8A6A".into(),
            selection_bg: "#4A3413".into(),
            selection_border: "#FFC04D".into(),
            modified_cell_bg: "#422D0C".into(),
            deleted_row_bg: "#471916".into(),
            inserted_row_bg: "#1D361C".into(),
            null_badge_bg: "#292217".into(),
            success: "#8BD450".into(),
            warning: "#FFB32C".into(),
            danger: "#FF6B57".into(),
        }
    }

    pub fn high_contrast_dark() -> Self {
        Self {
            id: "high-contrast-dark".into(),
            name: "High Contrast Dark".into(),
            author: "Unstring".into(),
            is_dark: true,
            bg_base: "#050608".into(),
            bg_sidebar: "#0A0C10".into(),
            bg_surface: "#11141B".into(),
            bg_elevated: "#1C212C".into(),
            bg_header: "#0E1117".into(),
            bg_row_alt: "#0A0D12".into(),
            border: "#748199".into(),
            accent: "#38BDF8".into(),
            accent_muted: "#0C4A6E".into(),
            text_primary: "#FFFFFF".into(),
            text_secondary: "#E6ECF5".into(),
            text_muted: "#B4BECE".into(),
            selection_bg: "#075985".into(),
            selection_border: "#7DD3FC".into(),
            modified_cell_bg: "#422806".into(),
            deleted_row_bg: "#4C0B10".into(),
            inserted_row_bg: "#07351B".into(),
            null_badge_bg: "#242A36".into(),
            success: "#4ADE80".into(),
            warning: "#FACC15".into(),
            danger: "#FB7185".into(),
        }
    }

    pub fn modern_light() -> Self {
        Self {
            id: "modern-light".into(),
            name: "Modern Light".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#FFFFFF".into(),
            bg_sidebar: "#F3F5F8".into(),
            bg_surface: "#F8F9FB".into(),
            bg_elevated: "#FFFFFF".into(),
            bg_header: "#EBEEF3".into(),
            bg_row_alt: "#F7F8FA".into(),
            border: "#D5DAE2".into(),
            accent: "#005FB8".into(),
            accent_muted: "#DDEAFB".into(),
            text_primary: "#1B1F24".into(),
            text_secondary: "#4A525D".into(),
            text_muted: "#6B7482".into(),
            selection_bg: "#D4E5FA".into(),
            selection_border: "#005FB8".into(),
            modified_cell_bg: "#FFF4CE".into(),
            deleted_row_bg: "#FDE7E9".into(),
            inserted_row_bg: "#DFF6DD".into(),
            null_badge_bg: "#EAECEF".into(),
            success: "#16825D".into(),
            warning: "#B86B00".into(),
            danger: "#C42B1C".into(),
        }
    }

    pub fn daylight_crisp() -> Self {
        Self {
            id: "daylight-crisp".into(),
            name: "Daylight Glare-Cut".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#FFFFFF".into(),
            bg_sidebar: "#EFF3F8".into(),
            bg_surface: "#FFFFFF".into(),
            bg_elevated: "#E6ECF5".into(),
            bg_header: "#E9EEF6".into(),
            bg_row_alt: "#F5F8FC".into(),
            border: "#B7C3D2".into(),
            accent: "#1D4ED8".into(),
            accent_muted: "#DBEAFE".into(),
            text_primary: "#0F172A".into(),
            text_secondary: "#334155".into(),
            text_muted: "#526075".into(),
            selection_bg: "#CFE2FF".into(),
            selection_border: "#1D4ED8".into(),
            modified_cell_bg: "#FEF3C7".into(),
            deleted_row_bg: "#FEE2E2".into(),
            inserted_row_bg: "#DCFCE7".into(),
            null_badge_bg: "#E2E8F0".into(),
            success: "#15803D".into(),
            warning: "#B45309".into(),
            danger: "#B91C1C".into(),
        }
    }

    pub fn paper_soft() -> Self {
        Self {
            id: "paper-soft".into(),
            name: "Soft Paper (Warm)".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#F5F1E6".into(),
            bg_sidebar: "#ECE6D7".into(),
            bg_surface: "#FAF7EF".into(),
            bg_elevated: "#FDFBF5".into(),
            bg_header: "#E5DEC9".into(),
            bg_row_alt: "#EFEAD9".into(),
            border: "#CFC6B2".into(),
            accent: "#9A4D14".into(),
            accent_muted: "#EDE0CE".into(),
            text_primary: "#26221C".into(),
            text_secondary: "#524B3F".into(),
            text_muted: "#766D5F".into(),
            selection_bg: "#E4D7C3".into(),
            selection_border: "#9A4D14".into(),
            modified_cell_bg: "#F3E4B5".into(),
            deleted_row_bg: "#F6D9D5".into(),
            inserted_row_bg: "#DCECC8".into(),
            null_badge_bg: "#E4DEC9".into(),
            success: "#2B7A4B".into(),
            warning: "#A66300".into(),
            danger: "#B8332A".into(),
        }
    }

    pub fn studio_neutral_light() -> Self {
        Self {
            id: "studio-neutral-light".into(),
            name: "Studio Neutral Light".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#F3F5F8".into(),
            bg_sidebar: "#E8ECF2".into(),
            bg_surface: "#FAFBFC".into(),
            bg_elevated: "#FFFFFF".into(),
            bg_header: "#E2E6EE".into(),
            bg_row_alt: "#ECEFF4".into(),
            border: "#C9D0DC".into(),
            accent: "#2563EB".into(),
            accent_muted: "#DCE6FA".into(),
            text_primary: "#1E242E".into(),
            text_secondary: "#475163".into(),
            text_muted: "#6B7689".into(),
            selection_bg: "#D4E3FC".into(),
            selection_border: "#2563EB".into(),
            modified_cell_bg: "#F9EDC4".into(),
            deleted_row_bg: "#F9DADA".into(),
            inserted_row_bg: "#D7F3DF".into(),
            null_badge_bg: "#DFE4EC".into(),
            success: "#198754".into(),
            warning: "#B4690E".into(),
            danger: "#C83232".into(),
        }
    }

    pub fn solarized_light() -> Self {
        Self {
            id: "solarized-light".into(),
            name: "Solarized Light".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#FDF6E3".into(),
            bg_sidebar: "#EEE8D5".into(),
            bg_surface: "#F5EFDC".into(),
            bg_elevated: "#FDF8EA".into(),
            bg_header: "#E6DFCB".into(),
            bg_row_alt: "#F7F0DC".into(),
            border: "#D0C6AD".into(),
            accent: "#268BD2".into(),
            accent_muted: "#D9E8F1".into(),
            text_primary: "#073642".into(),
            text_secondary: "#586E75".into(),
            text_muted: "#657B83".into(),
            selection_bg: "#D5E6EE".into(),
            selection_border: "#268BD2".into(),
            modified_cell_bg: "#F3E4B5".into(),
            deleted_row_bg: "#F8D7D4".into(),
            inserted_row_bg: "#DDF0CD".into(),
            null_badge_bg: "#E9E2CE".into(),
            success: "#2AA198".into(),
            warning: "#B58900".into(),
            danger: "#DC322F".into(),
        }
    }

    pub fn catppuccin_latte() -> Self {
        Self {
            id: "catppuccin-latte".into(),
            name: "Catppuccin Latte".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#EFF1F5".into(),
            bg_sidebar: "#E6E9EF".into(),
            bg_surface: "#F6F8FC".into(),
            bg_elevated: "#FFFFFF".into(),
            bg_header: "#DCE0E8".into(),
            bg_row_alt: "#E9ECF2".into(),
            border: "#BCC0CC".into(),
            accent: "#1E66F5".into(),
            accent_muted: "#D5E2FB".into(),
            text_primary: "#4C4F69".into(),
            text_secondary: "#5C5F77".into(),
            text_muted: "#6C6F85".into(),
            selection_bg: "#D2E0FA".into(),
            selection_border: "#1E66F5".into(),
            modified_cell_bg: "#F6E5C0".into(),
            deleted_row_bg: "#F4D1DA".into(),
            inserted_row_bg: "#D6EFD4".into(),
            null_badge_bg: "#DCE0E8".into(),
            success: "#40A02B".into(),
            warning: "#DF8E1D".into(),
            danger: "#D20F39".into(),
        }
    }

    pub fn high_contrast_light() -> Self {
        Self {
            id: "high-contrast-light".into(),
            name: "High Contrast Light".into(),
            author: "Unstring".into(),
            is_dark: false,
            bg_base: "#FFFFFF".into(),
            bg_sidebar: "#F3F4F6".into(),
            bg_surface: "#FFFFFF".into(),
            bg_elevated: "#E5E7EB".into(),
            bg_header: "#F1F5F9".into(),
            bg_row_alt: "#F8FAFC".into(),
            border: "#475569".into(),
            accent: "#0044CC".into(),
            accent_muted: "#DBEAFE".into(),
            text_primary: "#000000".into(),
            text_secondary: "#111827".into(),
            text_muted: "#334155".into(),
            selection_bg: "#BFDBFE".into(),
            selection_border: "#0044CC".into(),
            modified_cell_bg: "#FEF08A".into(),
            deleted_row_bg: "#FECACA".into(),
            inserted_row_bg: "#BBF7D0".into(),
            null_badge_bg: "#E2E8F0".into(),
            success: "#166534".into(),
            warning: "#92400E".into(),
            danger: "#991B1B".into(),
        }
    }
}

pub fn parse_hex_color_rgba(hex: &str) -> Option<(u8, u8, u8, u8)> {
    let clean = hex.trim().trim_start_matches('#');
    if !clean.is_ascii() {
        return None;
    }
    match clean.len() {
        6 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            Some((r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let a = u8::from_str_radix(&clean[6..8], 16).ok()?;
            Some((r, g, b, a))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_unicode_color_is_rejected_without_slicing_a_codepoint() {
        assert_eq!(parse_hex_color_rgba("#1é234"), None);
        assert_eq!(parse_hex_color_rgba("#1é23456"), None);
    }

    #[test]
    fn all_builtin_themes_have_valid_colors_and_oled_visibility() {
        let themes = KoshThemeSpec::builtins();
        assert!(themes.iter().any(|t| t.is_dark));
        assert!(themes.iter().any(|t| !t.is_dark));
        for t in &themes {
            for hex in [
                &t.bg_base,
                &t.bg_sidebar,
                &t.bg_surface,
                &t.bg_elevated,
                &t.bg_header,
                &t.bg_row_alt,
                &t.border,
                &t.accent,
                &t.accent_muted,
                &t.text_primary,
                &t.text_secondary,
                &t.text_muted,
                &t.selection_bg,
                &t.selection_border,
                &t.modified_cell_bg,
                &t.deleted_row_bg,
                &t.inserted_row_bg,
                &t.null_badge_bg,
                &t.success,
                &t.warning,
                &t.danger,
            ] {
                assert!(
                    parse_hex_color_rgba(hex).is_some(),
                    "invalid color {hex} in theme {}",
                    t.id
                );
            }
        }
        let oled = themes.iter().find(|t| t.id == "true-black-oled").unwrap();
        assert_eq!(oled.bg_base, "#000000");
        assert_eq!(oled.bg_sidebar, "#000000");
        assert_eq!(oled.bg_row_alt, "#000000");
        let (br, bg, bb, _) = parse_hex_color_rgba(&oled.border).unwrap();
        assert!(
            br > 30 && bg > 30 && bb > 40,
            "OLED borders must remain clearly visible"
        );
        assert_eq!(
            KoshThemeSpec::canonical_id("vscode-modern-dark"),
            "modern-dark"
        );
    }
}
