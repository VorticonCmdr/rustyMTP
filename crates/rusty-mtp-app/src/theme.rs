use rune::{Color, hex};

use crate::config::ThemeMode;
use crate::fs_source::FileKind;

#[inline]
pub fn hex_color(s: &str) -> Color {
    hex(s).expect("valid sRGB hex color")
}

/// Color palette for the Rune desktop explorer UI.
#[derive(Debug, Clone, Copy)]
pub struct ThemeColors {
    pub bg_window: Color,
    pub bg_toolbar: Color,
    pub bg_surface: Color,
    pub bg_pane_header: Color,
    pub bg_row_alt: Color,
    pub bg_row_hover: Color,
    pub bg_row_selected: Color,
    pub bg_row_selected_inactive: Color,
    pub bg_input: Color,
    pub bg_popover: Color,
    pub bg_badge: Color,
    pub border: Color,
    pub border_focus: Color,
    pub divider: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_text: Color,
    pub danger: Color,
    pub warning: Color,
    pub success: Color,
    pub icon_folder: Color,
    pub icon_image: Color,
    pub icon_video: Color,
    pub icon_audio: Color,
    pub icon_doc: Color,
    pub icon_archive: Color,
    pub icon_code: Color,
    pub icon_other: Color,
}

impl ThemeColors {
    pub fn is_dark(mode: ThemeMode, system_dark: bool) -> bool {
        match mode {
            ThemeMode::System => system_dark,
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        }
    }

    pub fn for_mode(mode: ThemeMode, system_dark: bool) -> Self {
        if Self::is_dark(mode, system_dark) {
            Self {
                bg_window: hex_color("#14161A"),
                bg_toolbar: hex_color("#1A1D23"),
                bg_surface: hex_color("#181B20"),
                bg_pane_header: hex_color("#1E2229"),
                bg_row_alt: hex_color("#1B1E24"),
                bg_row_hover: hex_color("#252A33"),
                bg_row_selected: hex_color("#224066"),
                bg_row_selected_inactive: hex_color("#252D3A"),
                bg_input: hex_color("#121418"),
                bg_popover: hex_color("#21252D"),
                bg_badge: hex_color("#272C36"),
                border: hex_color("#2B303B"),
                border_focus: hex_color("#4C8EDA"),
                divider: hex_color("#2F3542"),
                text_primary: hex_color("#E6E9EF"),
                text_secondary: hex_color("#A6B0C2"),
                text_muted: hex_color("#6D7688"),
                accent: hex_color("#3B82F6"),
                accent_hover: hex_color("#5493F8"),
                accent_text: hex_color("#FFFFFF"),
                danger: hex_color("#E05A66"),
                warning: hex_color("#E0A546"),
                success: hex_color("#49B675"),
                icon_folder: hex_color("#F19E39"),
                icon_image: hex_color("#56B6C2"),
                icon_video: hex_color("#C678DD"),
                icon_audio: hex_color("#61AFEF"),
                icon_doc: hex_color("#98C379"),
                icon_archive: hex_color("#D19A66"),
                icon_code: hex_color("#73D0FF"),
                icon_other: hex_color("#8892A4"),
            }
        } else {
            Self {
                bg_window: hex_color("#F3F5F8"),
                bg_toolbar: hex_color("#E9ECF1"),
                bg_surface: hex_color("#FFFFFF"),
                bg_pane_header: hex_color("#F5F7FA"),
                bg_row_alt: hex_color("#F9FAFC"),
                bg_row_hover: hex_color("#EDF2F8"),
                bg_row_selected: hex_color("#D6E7FC"),
                bg_row_selected_inactive: hex_color("#E5E9F0"),
                bg_input: hex_color("#FFFFFF"),
                bg_popover: hex_color("#FFFFFF"),
                bg_badge: hex_color("#E3E7EE"),
                border: hex_color("#D5DBE4"),
                border_focus: hex_color("#2563EB"),
                divider: hex_color("#CBD2DC"),
                text_primary: hex_color("#181C24"),
                text_secondary: hex_color("#4B5565"),
                text_muted: hex_color("#7C8799"),
                accent: hex_color("#2563EB"),
                accent_hover: hex_color("#1D4ED8"),
                accent_text: hex_color("#FFFFFF"),
                danger: hex_color("#DC2626"),
                warning: hex_color("#D97706"),
                success: hex_color("#16A34A"),
                icon_folder: hex_color("#F19E39"),
                icon_image: hex_color("#0891B2"),
                icon_video: hex_color("#9333EA"),
                icon_audio: hex_color("#2563EB"),
                icon_doc: hex_color("#16A34A"),
                icon_archive: hex_color("#B45309"),
                icon_code: hex_color("#0284C7"),
                icon_other: hex_color("#64748B"),
            }
        }
    }

    pub const fn icon_color(&self, kind: FileKind) -> Color {
        match kind {
            FileKind::Folder => self.icon_folder,
            FileKind::Image => self.icon_image,
            FileKind::Video => self.icon_video,
            FileKind::Audio => self.icon_audio,
            FileKind::Document => self.icon_doc,
            FileKind::Archive => self.icon_archive,
            FileKind::Code => self.icon_code,
            FileKind::Other => self.icon_other,
        }
    }
}
