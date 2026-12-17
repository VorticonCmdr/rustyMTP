use gpui::{Rgba, WindowAppearance, rgb};

use crate::config::ThemeMode;
use crate::fs_source::FileKind;

/// Color palette for the pure-GPUI explorer UI.
#[derive(Debug, Clone, Copy)]
pub struct ThemeColors {
    pub bg_window: Rgba,
    pub bg_toolbar: Rgba,
    pub bg_surface: Rgba,
    pub bg_pane_header: Rgba,
    pub bg_row_alt: Rgba,
    pub bg_row_hover: Rgba,
    pub bg_row_selected: Rgba,
    pub bg_row_selected_inactive: Rgba,
    pub bg_input: Rgba,
    pub bg_popover: Rgba,
    pub bg_badge: Rgba,
    pub border: Rgba,
    pub border_focus: Rgba,
    pub divider: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_text: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    pub success: Rgba,
    pub icon_folder: Rgba,
    pub icon_image: Rgba,
    pub icon_video: Rgba,
    pub icon_audio: Rgba,
    pub icon_doc: Rgba,
    pub icon_archive: Rgba,
    pub icon_code: Rgba,
    pub icon_other: Rgba,
}

impl ThemeColors {
    pub fn for_mode(mode: ThemeMode) -> Self {
        Self::for_mode_and_appearance(mode, WindowAppearance::Dark)
    }

    pub fn for_mode_and_appearance(mode: ThemeMode, appearance: WindowAppearance) -> Self {
        let effective = match mode {
            ThemeMode::System => match appearance {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
            },
            other => other,
        };
        match effective {
            ThemeMode::Dark | ThemeMode::System => Self {
                bg_window: rgb(0x14161A),
                bg_toolbar: rgb(0x1A1D23),
                bg_surface: rgb(0x181B20),
                bg_pane_header: rgb(0x1E2229),
                bg_row_alt: rgb(0x1B1E24),
                bg_row_hover: rgb(0x252A33),
                bg_row_selected: rgb(0x224066),
                bg_row_selected_inactive: rgb(0x252D3A),
                bg_input: rgb(0x121418),
                bg_popover: rgb(0x21252D),
                bg_badge: rgb(0x272C36),
                border: rgb(0x2B303B),
                border_focus: rgb(0x4C8EDA),
                divider: rgb(0x2F3542),
                text_primary: rgb(0xE6E9EF),
                text_secondary: rgb(0xA6B0C2),
                text_muted: rgb(0x6D7688),
                accent: rgb(0x3B82F6),
                accent_hover: rgb(0x5493F8),
                accent_text: rgb(0xFFFFFF),
                danger: rgb(0xE05A66),
                warning: rgb(0xE0A546),
                success: rgb(0x49B675),
                icon_folder: rgb(0xE6A94D),
                icon_image: rgb(0x56B6C2),
                icon_video: rgb(0xC678DD),
                icon_audio: rgb(0x61AFEF),
                icon_doc: rgb(0x98C379),
                icon_archive: rgb(0xD19A66),
                icon_code: rgb(0x73D0FF),
                icon_other: rgb(0x8892A4),
            },
            ThemeMode::Light => Self {
                bg_window: rgb(0xF3F5F8),
                bg_toolbar: rgb(0xE9ECF1),
                bg_surface: rgb(0xFFFFFF),
                bg_pane_header: rgb(0xF5F7FA),
                bg_row_alt: rgb(0xF9FAFC),
                bg_row_hover: rgb(0xEDF2F8),
                bg_row_selected: rgb(0xD6E7FC),
                bg_row_selected_inactive: rgb(0xE5E9F0),
                bg_input: rgb(0xFFFFFF),
                bg_popover: rgb(0xFFFFFF),
                bg_badge: rgb(0xE3E7EE),
                border: rgb(0xD5DBE4),
                border_focus: rgb(0x2563EB),
                divider: rgb(0xCBD2DC),
                text_primary: rgb(0x181C24),
                text_secondary: rgb(0x4B5565),
                text_muted: rgb(0x7C8799),
                accent: rgb(0x2563EB),
                accent_hover: rgb(0x1D4ED8),
                accent_text: rgb(0xFFFFFF),
                danger: rgb(0xDC2626),
                warning: rgb(0xD97706),
                success: rgb(0x16A34A),
                icon_folder: rgb(0xD98A1C),
                icon_image: rgb(0x0891B2),
                icon_video: rgb(0x9333EA),
                icon_audio: rgb(0x2563EB),
                icon_doc: rgb(0x16A34A),
                icon_archive: rgb(0xB45309),
                icon_code: rgb(0x0284C7),
                icon_other: rgb(0x64748B),
            },
        }
    }

    pub const fn icon_color(&self, kind: FileKind) -> Rgba {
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
