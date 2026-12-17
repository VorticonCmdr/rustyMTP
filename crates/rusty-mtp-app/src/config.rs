use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::fs_source::{SortKey, SortOrder};

/// Preset density levels controlling font size, icon scale, and row padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DensityPreset {
    UltraCompact,
    #[default]
    Compact,
    Comfortable,
    Spacious,
}

impl DensityPreset {
    pub const ALL: [Self; 4] = [
        Self::UltraCompact,
        Self::Compact,
        Self::Comfortable,
        Self::Spacious,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::UltraCompact => "Ultra-Compact",
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
        }
    }

    pub const fn default_font_size(self) -> f32 {
        match self {
            Self::UltraCompact => 11.0,
            Self::Compact => 12.5,
            Self::Comfortable => 14.0,
            Self::Spacious => 15.5,
        }
    }

    pub const fn default_list_icon_size(self) -> f32 {
        match self {
            Self::UltraCompact => 12.0,
            Self::Compact => 14.0,
            Self::Comfortable => 16.0,
            Self::Spacious => 20.0,
        }
    }

    pub const fn default_grid_icon_size(self) -> f32 {
        match self {
            Self::UltraCompact => 36.0,
            Self::Compact => 48.0,
            Self::Comfortable => 64.0,
            Self::Spacious => 84.0,
        }
    }

    pub const fn row_padding_y(self) -> f32 {
        match self {
            Self::UltraCompact => 3.0,
            Self::Compact => 5.0,
            Self::Comfortable => 8.0,
            Self::Spacious => 11.0,
        }
    }
}

/// File browser layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    List,
    Grid,
}

/// Application color theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

/// Dual-pane vs single-pane arrangement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PaneLayout {
    #[default]
    Dual,
    LocalOnly,
    DeviceOnly,
}

/// Strategy when a transferred file or folder already exists at the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConflictPolicy {
    #[default]
    Rename,
    Overwrite,
    Skip,
    SkipIfSameSize,
}

impl ConflictPolicy {
    pub const ALL: [Self; 4] = [
        Self::Rename,
        Self::Overwrite,
        Self::Skip,
        Self::SkipIfSameSize,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Rename => "Rename",
            Self::Overwrite => "Overwrite",
            Self::Skip => "Skip",
            Self::SkipIfSameSize => "Skip Same Size",
        }
    }
}

/// Toggleable columns in list view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnVisibility {
    pub size: bool,
    pub modified: bool,
    pub kind: bool,
}

impl Default for ColumnVisibility {
    fn default() -> Self {
        Self {
            size: true,
            modified: true,
            kind: true,
        }
    }
}

/// Column widths in logical pixels for list view.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnWidths {
    pub size: f32,
    pub modified: f32,
    pub kind: f32,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            size: 84.0,
            modified: 132.0,
            kind: 76.0,
        }
    }
}

/// Persisted user preferences for appearance, density, columns, and pane layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub density: DensityPreset,
    pub font_size: f32,
    pub list_icon_size: f32,
    pub grid_icon_size: f32,
    pub view_mode: ViewMode,
    pub theme: ThemeMode,
    pub show_hidden: bool,
    pub folders_first: bool,
    pub mono_numbers: bool,
    pub columns: ColumnVisibility,
    pub column_widths: ColumnWidths,
    pub split_ratio: f32,
    pub pane_layout: PaneLayout,
    pub swapped: bool,
    pub conflict_policy: ConflictPolicy,
    pub show_sidebar: bool,
    pub show_mock_device: bool,
    pub check_updates_on_startup: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub last_local_path: Option<String>,
    pub local_sort_key: SortKey,
    pub local_sort_order: SortOrder,
    pub device_sort_key: SortKey,
    pub device_sort_order: SortOrder,
}

impl Default for AppConfig {
    fn default() -> Self {
        let density = DensityPreset::Compact;
        Self {
            density,
            font_size: density.default_font_size(),
            list_icon_size: density.default_list_icon_size(),
            grid_icon_size: density.default_grid_icon_size(),
            view_mode: ViewMode::List,
            theme: ThemeMode::System,
            show_hidden: false,
            folders_first: true,
            mono_numbers: true,
            columns: ColumnVisibility::default(),
            column_widths: ColumnWidths::default(),
            split_ratio: 0.5,
            pane_layout: PaneLayout::Dual,
            swapped: false,
            conflict_policy: ConflictPolicy::Rename,
            show_sidebar: true,
            show_mock_device: false,
            check_updates_on_startup: true,
            window_width: 1220.0,
            window_height: 780.0,
            last_local_path: None,
            local_sort_key: SortKey::Name,
            local_sort_order: SortOrder::Asc,
            device_sort_key: SortKey::Name,
            device_sort_order: SortOrder::Asc,
        }
    }
}

impl AppConfig {
    /// Apply a density preset and update font and icon sizes to match.
    pub fn apply_preset(&mut self, preset: DensityPreset) {
        self.density = preset;
        self.font_size = preset.default_font_size();
        self.list_icon_size = preset.default_list_icon_size();
        self.grid_icon_size = preset.default_grid_icon_size();
        self.clamp();
    }

    /// Computed list row height in logical pixels.
    pub fn row_height(&self) -> f32 {
        let content = self.font_size.max(self.list_icon_size);
        (content + self.density.row_padding_y() * 2.0 + 2.0).round()
    }

    /// Increase font and icon sizes cleanly.
    pub fn zoom_in(&mut self) {
        self.font_size += 1.0;
        self.list_icon_size += 1.5;
        self.grid_icon_size += 8.0;
        self.clamp();
    }

    /// Decrease font and icon sizes cleanly.
    pub fn zoom_out(&mut self) {
        self.font_size -= 1.0;
        self.list_icon_size -= 1.5;
        self.grid_icon_size -= 8.0;
        self.clamp();
    }

    /// Reset font and icon sizes to the active density preset defaults.
    pub fn reset_scale(&mut self) {
        self.apply_preset(self.density);
    }

    /// Clamp all numeric settings to valid UI bounds.
    pub fn clamp(&mut self) {
        self.font_size = self.font_size.clamp(10.0, 20.0);
        self.list_icon_size = self.list_icon_size.clamp(10.0, 32.0);
        self.grid_icon_size = self.grid_icon_size.clamp(32.0, 128.0);
        self.split_ratio = self.split_ratio.clamp(0.2, 0.8);
        self.column_widths.size = self.column_widths.size.clamp(56.0, 180.0);
        self.column_widths.modified = self.column_widths.modified.clamp(96.0, 220.0);
        self.column_widths.kind = self.column_widths.kind.clamp(52.0, 160.0);
        self.window_width = self.window_width.clamp(720.0, 3840.0);
        self.window_height = self.window_height.clamp(480.0, 2160.0);
    }

    /// Platform-standard config file path (`~/Library/Application Support/rustymtp/config.toml` on macOS).
    pub fn config_path() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME").map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("rustymtp")
                    .join("config.toml")
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
                Some(PathBuf::from(xdg).join("rustymtp").join("config.toml"))
            } else {
                std::env::var_os("HOME").map(|home| {
                    PathBuf::from(home)
                        .join(".config")
                        .join("rustymtp")
                        .join("config.toml")
                })
            }
        }
    }

    /// Load configuration from disk, falling back to defaults if absent or invalid.
    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(contents) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg: Self = toml::from_str(&contents).unwrap_or_default();
        cfg.clamp();
        cfg
    }

    /// Persist configuration to disk best-effort.
    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = toml::to_string_pretty(self) {
            let _ = fs::write(path, serialized);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_presets() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.density, DensityPreset::Compact);
        assert_eq!(cfg.font_size, 12.5);
        assert_eq!(cfg.list_icon_size, 14.0);
        assert_eq!(cfg.row_height(), 26.0);
        assert!(!cfg.show_mock_device);
        assert!(cfg.check_updates_on_startup);

        cfg.apply_preset(DensityPreset::UltraCompact);
        assert_eq!(cfg.font_size, 11.0);
        assert_eq!(cfg.list_icon_size, 12.0);
        assert_eq!(cfg.row_height(), 20.0);

        cfg.apply_preset(DensityPreset::Spacious);
        assert_eq!(cfg.font_size, 15.5);
        assert_eq!(cfg.list_icon_size, 20.0);
    }

    #[test]
    fn clamping_and_toml_round_trip() {
        let mut cfg = AppConfig {
            font_size: 99.0,
            list_icon_size: 2.0,
            grid_icon_size: 400.0,
            split_ratio: 0.05,
            show_mock_device: true,
            check_updates_on_startup: false,
            ..Default::default()
        };
        cfg.clamp();
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.list_icon_size, 10.0);
        assert_eq!(cfg.grid_icon_size, 128.0);
        assert_eq!(cfg.split_ratio, 0.2);

        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(parsed, cfg);
    }
}
