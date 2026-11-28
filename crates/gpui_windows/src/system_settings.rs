use std::{
    cell::Cell,
    ffi::{c_uint, c_void},
};

use gpui::AccessibilityDisplay;
use gpui_util::ResultExt;
use windows::{
    Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SPI_GETWHEELSCROLLCHARS,
            SPI_GETWHEELSCROLLLINES, SPI_SETCLIENTAREAANIMATION, SPI_SETHIGHCONTRAST,
            SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SystemParametersInfoW,
        },
    },
    core::BOOL,
};

/// Windows settings pulled from SystemParametersInfo
/// https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-systemparametersinfow
#[derive(Default, Debug, Clone)]
pub(crate) struct WindowsSystemSettings {
    pub(crate) mouse_wheel_settings: MouseWheelSettings,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct MouseWheelSettings {
    /// SEE: SPI_GETWHEELSCROLLCHARS
    pub(crate) wheel_scroll_chars: Cell<u32>,
    /// SEE: SPI_GETWHEELSCROLLLINES
    pub(crate) wheel_scroll_lines: Cell<u32>,
}

impl WindowsSystemSettings {
    pub(crate) fn new() -> Self {
        let mut settings = Self::default();
        settings.init();
        settings
    }

    fn init(&mut self) {
        self.mouse_wheel_settings.update();
    }

    pub(crate) fn update(&self, wparam: usize) {
        match SYSTEM_PARAMETERS_INFO_ACTION(wparam as u32) {
            SPI_GETWHEELSCROLLLINES | SPI_GETWHEELSCROLLCHARS => self.update_mouse_wheel_settings(),
            _ => {}
        }
    }

    fn update_mouse_wheel_settings(&self) {
        self.mouse_wheel_settings.update();
    }
}

impl MouseWheelSettings {
    fn update(&self) {
        self.update_wheel_scroll_chars();
        self.update_wheel_scroll_lines();
    }

    fn update_wheel_scroll_chars(&self) {
        let mut value = c_uint::default();
        let result = unsafe {
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLCHARS,
                0,
                Some((&mut value) as *mut c_uint as *mut c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
        };

        if result.log_err() != None && self.wheel_scroll_chars.get() != value {
            self.wheel_scroll_chars.set(value);
        }
    }

    fn update_wheel_scroll_lines(&self) {
        let mut value = c_uint::default();
        let result = unsafe {
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                Some((&mut value) as *mut c_uint as *mut c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
        };

        if result.log_err() != None && self.wheel_scroll_lines.get() != value {
            self.wheel_scroll_lines.set(value);
        }
    }
}

/// Reads the system's accessibility preferences for what an app shows.
///
/// A setting that can't be read counts as off, so a failed read never takes
/// effects away from the user.
pub(crate) fn accessibility_display() -> AccessibilityDisplay {
    AccessibilityDisplay {
        reduce_motion: !client_area_animation_enabled(),
        reduce_transparency: !transparency_effects_enabled(),
        increase_contrast: high_contrast_enabled(),
    }
}

/// Whether a `WM_SETTINGCHANGE` can change [`accessibility_display`]: the
/// animation and high contrast parameters, or the personalization area that
/// holds the transparency effects switch.
pub(crate) fn changes_accessibility_display(action: usize, area: Option<&str>) -> bool {
    match SYSTEM_PARAMETERS_INFO_ACTION(action as u32) {
        SPI_SETCLIENTAREAANIMATION | SPI_SETHIGHCONTRAST => true,
        _ => action == 0 && area == Some("ImmersiveColorSet"),
    }
}

/// Settings > Accessibility > Visual effects > Animation effects.
fn client_area_animation_enabled() -> bool {
    let mut enabled = BOOL::default();
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled) as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    };
    result.log_err().is_none() || enabled.as_bool()
}

/// Settings > Accessibility > Contrast themes.
fn high_contrast_enabled() -> bool {
    let mut high_contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            high_contrast.cbSize,
            Some((&mut high_contrast) as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    };
    result.log_err().is_some() && high_contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
}

/// Settings > Accessibility > Visual effects > Transparency effects. Windows
/// keeps this switch only in the registry, and it is on when the value is
/// missing.
fn transparency_effects_enabled() -> bool {
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_u32("EnableTransparency"))
        .map_or(true, |value| value != 0)
}
