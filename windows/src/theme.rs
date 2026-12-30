use std::ptr;

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, w};

/// 窓の配色。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub background: COLORREF,
    pub border: COLORREF,
    pub text: COLORREF,
    pub faint: COLORREF,
    pub selection: COLORREF,
    pub selected_text: COLORREF,
    pub selected_faint: COLORREF,
    pub accent: COLORREF,
}

impl Theme {
    pub const LIGHT: Self = Self {
        background: rgb(0xfb_fbfb),
        border: rgb(0xd0_d0d0),
        text: rgb(0x1b_1b1b),
        faint: rgb(0x6a_6a6a),
        selection: rgb(0xeb_ebeb),
        selected_text: rgb(0x1b_1b1b),
        selected_faint: rgb(0x5f_5f5f),
        accent: rgb(0x00_67c0),
    };

    pub const DARK: Self = Self {
        background: rgb(0x2b_2b2b),
        border: rgb(0x47_4747),
        text: rgb(0xff_ffff),
        faint: rgb(0xa8_a8a8),
        selection: rgb(0x3d_3d3d),
        selected_text: rgb(0xff_ffff),
        selected_faint: rgb(0xc0_c0c0),
        accent: rgb(0x60_b8f0),
    };

    /// Windowsの設定に合わせる。
    pub fn current() -> Self {
        if is_high_contrast() {
            Self::system()
        } else if is_dark(w!("AppsUseLightTheme")) {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    /// ハイコントラストでは、使う人が選んだ色だけを使う。
    fn system() -> Self {
        let color = |index| COLORREF(unsafe { GetSysColor(index) });
        Self {
            background: color(COLOR_WINDOW),
            border: color(COLOR_WINDOWTEXT),
            text: color(COLOR_WINDOWTEXT),
            faint: color(COLOR_WINDOWTEXT),
            selection: color(COLOR_HIGHLIGHT),
            selected_text: color(COLOR_HIGHLIGHTTEXT),
            selected_faint: color(COLOR_HIGHLIGHTTEXT),
            accent: color(COLOR_HIGHLIGHTTEXT),
        }
    }
}

const fn rgb(color: u32) -> COLORREF {
    COLORREF((color & 0xff) << 16 | color & 0xff00 | color >> 16)
}

fn is_high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some(ptr::from_mut(&mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && contrast.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
}

/// タスクバーは、アプリの窓とは別に色を選べる。
pub fn taskbar_is_dark() -> bool {
    if is_high_contrast() {
        let background = unsafe { GetSysColor(COLOR_WINDOW) };
        // 赤、緑、青の合計が、白の半分より小さい。
        (0..3).map(|i| background >> (8 * i) & 0xff).sum::<u32>() < 0xff * 3 / 2
    } else {
        is_dark(w!("SystemUsesLightTheme"))
    }
}

fn is_dark(setting: PCWSTR) -> bool {
    let mut is_light = 1u32;
    let mut size = size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            setting,
            RRF_RT_REG_DWORD,
            None,
            Some(ptr::from_mut(&mut is_light).cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && is_light == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAGの相対輝度によるコントラスト比。
    fn contrast(a: COLORREF, b: COLORREF) -> f64 {
        let luminance = |color: COLORREF| {
            let channel = |shift: u32| {
                let value = f64::from(color.0 >> shift & 0xff) / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(0) + 0.7152 * channel(8) + 0.0722 * channel(16) + 0.05
        };
        let (a, b) = (luminance(a), luminance(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn every_text_is_readable_on_its_background() {
        for theme in [Theme::LIGHT, Theme::DARK] {
            for (text, background) in [
                (theme.text, theme.background),
                (theme.faint, theme.background),
                (theme.selected_text, theme.selection),
                (theme.selected_faint, theme.selection),
            ] {
                assert!(contrast(text, background) >= 4.5, "{theme:?}");
            }
        }
    }
}
