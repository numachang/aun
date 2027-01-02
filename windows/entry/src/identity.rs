//! 入口と本体で同じクラスを使う。従来のaunはRust版として更新する。
use windows_core::GUID;

pub const TEXT_SERVICE: GUID = if cfg!(feature = "blood-edition") {
    GUID::from_u128(0x00c9dd11_cdda_4c03_b167_5f622f6a54e9)
} else {
    GUID::from_u128(0x3e3c8ae6_dd5d_4203_8d95_453a4c290ea2)
};
