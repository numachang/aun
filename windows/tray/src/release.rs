//! GitHubのリリースから、入っている版の新しいインストーラーを選ぶ。

use std::fmt;

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let numbers = text.split('.').map(|number| number.parse().ok());
        let numbers: Vec<_> = numbers.collect::<Option<_>>()?;
        Some(Self(numbers.try_into().ok()?))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        let Self([major, minor, patch]) = self;
        write!(to, "{major}.{minor}.{patch}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Installer {
    pub version: Version,
    pub name: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// 1つのリリースにある、両方の版のインストーラー。
#[derive(Debug)]
pub struct Release {
    pub version: Version,
    installers: Vec<Installer>,
}

impl Release {
    /// `json`は、GitHubのAPIの答え。中身を確かめられないファイルは除く。
    pub fn parse(json: &[u8]) -> Option<Self> {
        let release: Value = serde_json::from_slice(json).ok()?;
        let version = Version::parse(release["tag_name"].as_str()?.strip_prefix('v')?)?;
        let installers = release["assets"].as_array()?.iter().filter_map(|asset| {
            Some(Installer {
                version,
                name: file_name(asset["name"].as_str()?)?,
                size: asset["size"].as_u64()?,
                sha256: bytes(asset["digest"].as_str()?.strip_prefix("sha256:")?)?,
            })
        });
        Some(Self {
            version,
            installers: installers.collect(),
        })
    }

    /// 名前は、`windows/setup/installer.ps1`が付ける。
    pub fn installer(&self, product: &str) -> Option<&Installer> {
        let start = format!("{product}-{}-", self.version);
        let mut installers = self.installers.iter();
        installers.find(|one| one.name.starts_with(&start) && one.name.ends_with("-setup.exe"))
    }
}

/// URLとファイルの名前に使うので、ほかの場所を指す文字を受け取らない。
fn file_name(name: &str) -> Option<String> {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.');
    name.chars().all(is_plain).then(|| name.to_owned())
}

fn bytes(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, at) in bytes.iter_mut().zip((0..).step_by(2)) {
        *byte = u8::from_str_radix(&hex[at..at + 2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asset(name: &str) -> Value {
        json!({ "name": name, "size": 9, "digest": format!("sha256:{}", "0f".repeat(32)) })
    }

    fn release(tag: &str, assets: &[Value]) -> Option<Release> {
        Release::parse(&serde_json::to_vec(&json!({ "tag_name": tag, "assets": assets })).unwrap())
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("0.10.0") > version("0.9.1"));
        assert!(version("1.0.0") > version("0.10.9"));
        assert_eq!(version("0.10.0").to_string(), "0.10.0");
        for text in ["", "0.2", "0.2.0.1", "0.2.0-rc1", "0.2.x"] {
            assert_eq!(Version::parse(text), None, "{text}");
        }
    }

    #[test]
    fn each_edition_gets_its_own_installer() {
        let names = [
            "aun-blood-0.2.0-abc1234-fastload-native-setup.exe",
            "aun-0.2.0-abc1234-setup.exe",
        ];
        let release = release("v0.2.0", &names.map(asset)).unwrap();
        let name = |product| release.installer(product).map(|one| one.name.as_str());
        assert_eq!(name("aun"), Some(names[1]));
        assert_eq!(name("aun-blood"), Some(names[0]));
        let installer = release.installer("aun").unwrap();
        assert_eq!((installer.size, installer.sha256), (9, [0x0f; 32]));
    }

    #[test]
    fn files_that_cannot_be_trusted_are_left_out() {
        let name = "aun-0.2.0-abc1234-setup.exe";
        let mut without_digest = asset(name);
        without_digest["digest"] = Value::Null;
        let mut short_digest = asset(name);
        short_digest["digest"] = json!("sha256:0f0f");
        let elsewhere = asset("aun-0.2.0-/../../x-setup.exe");
        for asset in [without_digest, short_digest, elsewhere, asset("notes.txt")] {
            let release = release("v0.2.0", &[asset]).unwrap();
            assert_eq!(release.installer("aun"), None);
        }
        assert!(release("nightly", &[asset(name)]).is_none());
        assert!(Release::parse(b"<html>").is_none());
    }
}
