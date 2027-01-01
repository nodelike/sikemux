//! What a release's signature must say before anything installs it as an update. Every file a
//! release ships is signed with a comment naming that file and its version, and the signature
//! covers the comment. A feed is not signed, so nothing it says about a file is believed until
//! the comment says the same.

use base64::Engine;
use minisign_verify::{PublicKey, Signature, StreamVerifier};
use semver::Version;

/// Larger than any file a release ships.
pub const LARGEST_FILE: u64 = 512 << 20;

/// What an update replaces on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    MacApp,
    MacAppZst,
    AppImage,
    LinuxTar,
    Installer,
    HostCore,
}

impl Product {
    /// The file a release ships this as, for this machine's architecture.
    pub fn file(self, version: &Version) -> String {
        self.file_for_arch(version, std::env::consts::ARCH)
    }

    pub fn file_for_arch(self, version: &Version, arch: &str) -> String {
        match self {
            Self::MacApp => "Sikemux.app.tar.gz".into(),
            Self::MacAppZst => "Sikemux.app.tar.zst".into(),
            Self::AppImage => {
                let arch = match arch {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    other => other,
                };
                format!("Sikemux_{version}_{arch}.AppImage")
            }
            Self::LinuxTar => {
                let arch = match arch {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    other => other,
                };
                format!("Sikemux_{version}_{arch}.tar.gz")
            }
            Self::Installer => {
                let arch = match arch {
                    "x86_64" => "x64",
                    "aarch64" => "arm64",
                    other => other,
                };
                format!("Sikemux_{version}_{arch}-setup.exe")
            }
            Self::HostCore => format!("sikemux-host-{version}-linux-{arch}.tar.gz"),
        }
    }
}

/// Which releases a machine takes: stable ones alone, or nightlies and stable ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    fn takes(self, version: &Version) -> bool {
        version.pre.is_empty()
            || (self == Self::Nightly && version.pre.as_str().starts_with("nightly."))
    }
}

/// An update a feed offers, and what it would replace.
#[derive(Clone, Debug)]
pub struct Update {
    pub product: Product,
    pub version: Version,
    pub running: Version,
    pub channel: Channel,
}

impl Update {
    /// The file this update is, as a release names it.
    pub fn file(&self) -> String {
        self.product.file(&self.version)
    }

    /// The release's signature, once it says it was made for this update. What it says counts
    /// only after the file has been checked against it with `check`.
    pub fn signature(&self, encoded: &str) -> Result<UpdateSignature, String> {
        let unreadable = |error: String| format!("the release's signature: {error}");
        let text = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|error| unreadable(error.to_string()))?;
        let signature = Signature::decode(&String::from_utf8_lossy(&text))
            .map_err(|error| unreadable(error.to_string()))?;
        self.allows(signature.trusted_comment())?;
        Ok(UpdateSignature(signature))
    }

    fn allows(&self, comment: &str) -> Result<(), String> {
        let Self {
            version, running, ..
        } = self;
        if version <= running {
            return Err(format!("Sikemux {running} is already as new as {version}"));
        }
        if !self.channel.takes(version) {
            return Err(format!(
                "Sikemux {version} is not a release of this channel"
            ));
        }
        let file = self.file();
        let says = |field: String| comment.split('\t').any(|said| said == field);
        if says(format!("file:{file}")) && says(format!("version:{version}")) {
            return Ok(());
        }
        Err(format!(
            "the signature of {file} was not made for Sikemux {version} on this machine ({comment})"
        ))
    }
}

/// A signature made for one update, whose file has yet to be checked against it.
pub struct UpdateSignature(Signature);

impl UpdateSignature {
    pub fn check<'a>(&'a self, key: &'a PublicKey) -> Result<Check<'a>, String> {
        key.verify_stream(&self.0)
            .map(Check)
            .map_err(|_| "the release is signed with another key".to_owned())
    }
}

/// A file being checked against its signature as it comes.
pub struct Check<'a>(StreamVerifier<'a>);

impl Check<'_> {
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.0
            .finalize()
            .map_err(|_| "the download does not match the release's signature".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_tar_names_match_release_tarballs() {
        let stable = Version::parse("0.6.4").unwrap();
        let nightly = Version::parse("0.6.4-nightly.42").unwrap();
        assert_eq!(
            Product::LinuxTar.file_for_arch(&stable, "x86_64"),
            "Sikemux_0.6.4_amd64.tar.gz"
        );
        assert_eq!(
            Product::LinuxTar.file_for_arch(&nightly, "aarch64"),
            "Sikemux_0.6.4-nightly.42_arm64.tar.gz"
        );
    }

    #[test]
    fn linux_tar_trusted_comment_checks_file_version_and_channel() {
        let update = Update {
            product: Product::LinuxTar,
            version: Version::parse("0.6.4-nightly.42").unwrap(),
            running: Version::parse("0.6.4-nightly.41").unwrap(),
            channel: Channel::Nightly,
        };
        let file = update.file();
        assert!(update
            .allows(&format!(
                "timestamp:0\tfile:{file}\tversion:0.6.4-nightly.42"
            ))
            .is_ok());
        assert!(update
            .allows("timestamp:0\tfile:Sikemux_0.6.4-nightly.42_amd64.AppImage\tversion:0.6.4-nightly.42")
            .is_err());
        assert!(update
            .allows(&format!(
                "timestamp:0\tfile:{file}\tversion:0.6.4-nightly.41"
            ))
            .is_err());

        let stable_only = Update {
            channel: Channel::Stable,
            ..update.clone()
        };
        assert!(stable_only
            .allows(&format!(
                "timestamp:0\tfile:{file}\tversion:0.6.4-nightly.42"
            ))
            .is_err());
    }

    #[test]
    fn mac_zst_trusted_comment_binds_zst_filename() {
        let update = Update {
            product: Product::MacAppZst,
            version: Version::parse("0.6.11").unwrap(),
            running: Version::parse("0.6.10").unwrap(),
            channel: Channel::Stable,
        };
        assert_eq!(update.file(), "Sikemux.app.tar.zst");
        assert!(update
            .allows("timestamp:0\tfile:Sikemux.app.tar.zst\tversion:0.6.11")
            .is_ok());
        assert!(update
            .allows("timestamp:0\tfile:Sikemux.app.tar.gz\tversion:0.6.11")
            .is_err());
        assert!(update
            .allows("timestamp:0\tfile:Sikemux.app.tar.zst\tversion:0.6.10")
            .is_err());
    }
}
