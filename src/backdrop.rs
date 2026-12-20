// SPDX-License-Identifier: MPL-2.0

//! Windows backdrop materials (Mica and Acrylic) for the application window.
//!
//! Upstream asks the compositor for a blur through a Wayland protocol. Windows
//! has no equivalent: an application asks DWM for a named material instead.
//! The application chooses the material through
//! [`Application::backdrop_material`](crate::app::Application::backdrop_material);
//! the runtime applies it when a window opens, when the theme changes, and
//! when the application requests a refresh (`Action::BackdropRefresh`).
//!
//! * **Mica** samples the desktop wallpaper instead of the windows behind it.
//!   It is the native material for application windows, and Windows dims it
//!   for unfocused windows on its own.
//! * **Acrylic** blurs whatever is behind the window and keeps a translucent
//!   tint. It uses the focus-independent acrylic accent policy.

/// The Windows material to use behind a window.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum Material {
    /// No backdrop: the window keeps the UI's own opaque surface.
    #[default]
    None,
    /// DWM's Mica, the native application-window material.
    Mica,
    /// The focus-independent acrylic accent policy.
    Acrylic,
}

/// Applies `material` to a native window.
///
/// `hwnd` is the window's `HWND` as an `isize`. `rounded` selects DWM's rounded
/// corner treatment, and `dark` tints the material for the current theme.
pub fn apply(hwnd: isize, material: Material, rounded: bool, dark: bool) -> Result<(), String> {
    windows_backdrop::apply(hwnd, material, rounded, dark)
}

mod windows_backdrop {
    //! The Win32 calls, kept private so the public API stays platform neutral.

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR,
        DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
        DwmSetWindowAttribute,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{s, w};

    use super::Material;

    #[repr(C)]
    struct AccentPolicy {
        state: i32,
        flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct CompositionAttributeData {
        attribute: i32,
        data: *mut core::ffi::c_void,
        size: usize,
    }

    type SetWindowCompositionAttribute =
        unsafe extern "system" fn(HWND, *mut CompositionAttributeData) -> i32;

    fn set_window_composition_attribute() -> Option<SetWindowCompositionAttribute> {
        use std::sync::OnceLock;
        static FUNCTION: OnceLock<Option<SetWindowCompositionAttribute>> = OnceLock::new();
        *FUNCTION.get_or_init(|| unsafe {
            let module = GetModuleHandleW(w!("user32.dll")).ok()?;
            let function = GetProcAddress(module, s!("SetWindowCompositionAttribute"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                SetWindowCompositionAttribute,
            >(function))
        })
    }

    const WCA_ACCENT_POLICY: i32 = 19;
    const ACCENT_DISABLED: i32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;

    pub(super) fn apply(
        hwnd: isize,
        material: Material,
        rounded: bool,
        dark: bool,
    ) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut _);
        unsafe {
            // The accent policy and the DWM material are mutually exclusive:
            // leaving a previous material in place would tint over acrylic.
            let _ = set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE);
            disable_accent(hwnd);

            // Apply the material first. The runtime keeps the window opaque
            // when this fails, so the cosmetic attributes below are best
            // effort and never hide the material's result.
            match material {
                Material::None => {}
                Material::Mica => {
                    set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_MAINWINDOW)?;
                }
                Material::Acrylic => {
                    if !enable_acrylic(hwnd) {
                        // Older Windows builds without the accent policy still
                        // have the documented transient material.
                        set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_TRANSIENTWINDOW)?;
                    }
                }
            }

            let corner = if rounded {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            let _ = set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner);

            let dark_mode: i32 = i32::from(dark);
            let _ = set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_mode);

            let no_border: u32 = DWMWA_COLOR_NONE;
            let _ = set(hwnd, DWMWA_BORDER_COLOR, &no_border);

            Ok(())
        }
    }

    unsafe fn enable_acrylic(hwnd: HWND) -> bool {
        let mut policy = AccentPolicy {
            state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
            flags: 0,
            // A non-zero alpha is required by the policy; the visible tint and
            // opacity are rendered by the UI.
            gradient_color: 0x0100_0000,
            animation_id: 0,
        };
        unsafe {
            set_window_composition_attribute()
                .is_some_and(|function| function(hwnd, &mut composition_data(&mut policy)) != 0)
        }
    }

    unsafe fn disable_accent(hwnd: HWND) {
        let mut policy = AccentPolicy {
            state: ACCENT_DISABLED,
            flags: 0,
            gradient_color: 0,
            animation_id: 0,
        };
        unsafe {
            if let Some(function) = set_window_composition_attribute() {
                function(hwnd, &mut composition_data(&mut policy));
            }
        }
    }

    fn composition_data(policy: &mut AccentPolicy) -> CompositionAttributeData {
        CompositionAttributeData {
            attribute: WCA_ACCENT_POLICY,
            data: policy as *mut _ as *mut core::ffi::c_void,
            size: core::mem::size_of::<AccentPolicy>(),
        }
    }

    unsafe fn set<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> Result<(), String> {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                value as *const T as *const core::ffi::c_void,
                core::mem::size_of::<T>() as u32,
            )
            .map_err(|error| format!("DwmSetWindowAttribute({attribute:?}): {error}"))
        }
    }
}
