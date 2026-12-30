//! An update installs only when the release key signed it as that update. The key and signatures
//! here were made for this test and sign nothing else.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpListener;

use base64::Engine;
use minisign_verify::PublicKey;
use semver::Version;
use sikemux_corekit::release_feed::{fetch_verified, fetch_verified_loopback_for_test, Asset};
use sikemux_release::{Channel, Product, Update};

const KEY: &str = "RWQ0xv5f7jp/edUQ4hMZ17LxJnjbcRTmRXJybFroWV/CtdZTUndTOZNH";
const BUILD: &[u8] = b"a build";
const SIGNATURE: &str =
    "RUQ0xv5f7jp/eVkICnO44auaGCZAkomeC778ORNPIG3uoi4BPur5VlstYL/LEhFGO7YONwRv8gthYA1IXbkzR6jNp569xRPv8gQ=";
const OLDER: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.gz\tversion:0.6.2",
    "pKJCamkt5iYm4YR4Wm5xR6kLlW5E+l30WEGTVS7iwSzWc2QwQXB8O9CU/wrLdIBzmSvq1venC3gmXorQHbcnDQ==",
);
const NEWER: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.gz\tversion:0.6.3",
    "XMVwMbsoir0a5X4wseZiqw1EwkQJmGRcBfUKHaHLxCVTHqRFT6eerEuSZWsrqsTD7+EnXNFwbllqsFbOyJDLDg==",
);
const NIGHTLY: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.gz\tversion:0.6.4-nightly.1",
    "Rd7xm7QeM/wMUpXRzuCCG7nX5nb11cuMTn/6XliqsMl56BE12VM0FMOlr/A4trQoHu83Piz9fCtGOdgiS9rIBA==",
);
const UNNAMED: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.gz",
    "2VdvKUzo1RF2agHfU7SNtw5h/YFey18YgfpaXI1yuJ33wCLh5WpmvUqudlTn+44i7ZQWtTo9YQau5VbiCaKXDA==",
);

const ZST_KEY: &str = "RWQRIjNEVWZ3iDbQLepY2TL+5mkTqfARK+OQJmg+AEUPiJu9+F6jtaxO";
const ZST_BUILD: &[u8] = b"zstd-updater-test-payload";
const ZST_SIGNATURE: &str =
    "RUQRIjNEVWZ3iONlVzqdSnh/JJ+jLMfV2wNZf+uOjZ5MxPkkk6wWwlgNRVtKYy7DRwSI/ZYokIyhDga7FpKgJopz7ElvucjHlQg=";
const ZST_NEWER: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.zst\tversion:0.6.11",
    "2s5+sR/T+axIDZmriKcoo3KiggPHfNKKi+B2N1y451ribA+Wzt8boKLfguNWCbK0zX1TJOG0a98blZutE9FAAg==",
);
const ZST_NIGHTLY: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.zst\tversion:0.6.12-nightly.1",
    "wNlV97IGSnnQ4jR8+xGzwZiDn2BT8W0I9k95JfBL+XgZ3u7aoXztVb215Jg6sBkQ09vVyxSZZSfAwyp/ERfqAg==",
);
const ZST_WRONG_FILE_GZ: (&str, &str) = (
    "timestamp:0\tfile:Sikemux.app.tar.gz\tversion:0.6.11",
    "uD3yiaV4LnAZXoymtRIVpO+9uvIz3WHUw8gE1dr88SaeV8/GNtg+jUk0LBBTQlimP9rm0+46J3zm8uy20LM6Bg==",
);

#[derive(Clone, Copy)]
struct SignedBlob<'a> {
    key: &'a str,
    body: &'static [u8],
    sig_line: &'a str,
}

async fn offer_with(
    blob: SignedBlob<'_>,
    claimed: &str,
    running: &str,
    channel: Channel,
    product: Product,
    (comment, over_comment): (&str, &str),
) -> Result<(), String> {
    let SignedBlob {
        key,
        body,
        sig_line,
    } = blob;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/build", server.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut asked, _) = server.accept().unwrap();
        let _ = asked.read(&mut [0; 4096]);
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
        asked.write_all(&[head.as_bytes(), body].concat()).unwrap();
    });
    let signature = base64::engine::general_purpose::STANDARD.encode(format!(
        "untrusted comment: test\n{sig_line}\ntrusted comment: {comment}\n{over_comment}\n"
    ));
    let update = Update {
        product,
        version: Version::parse(claimed).unwrap(),
        running: Version::parse(running).unwrap(),
        channel,
    };
    let folder = tempfile::tempdir().unwrap();
    fetch_verified_loopback_for_test(
        &update,
        &Asset {
            signature,
            url,
            zst: None,
        },
        &PublicKey::from_base64(key).unwrap(),
        &folder.path().join("build"),
        |_, _| {},
    )
    .await
}

async fn offer(
    claimed: &str,
    running: &str,
    channel: Channel,
    product: Product,
    signed: (&str, &str),
) -> Result<(), String> {
    offer_with(
        SignedBlob {
            key: KEY,
            body: BUILD,
            sig_line: SIGNATURE,
        },
        claimed,
        running,
        channel,
        product,
        signed,
    )
    .await
}

#[tokio::test]
async fn an_older_signed_build_is_not_an_update() {
    use Channel::{Nightly, Stable};
    use Product::{AppImage, MacApp};
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

    for (claimed, running, channel, signed) in [
        ("0.6.3", "0.6.2", Stable, NEWER),
        ("0.6.3", "0.6.3-nightly.9", Nightly, NEWER),
        ("0.6.4-nightly.1", "0.6.3", Nightly, NIGHTLY),
    ] {
        let offered = offer(claimed, running, channel, MacApp, signed).await;
        assert_eq!(offered, Ok(()), "{claimed} over {running}");
    }

    for (claimed, running, channel, product, signed) in [
        // An older build the feed calls newer.
        ("0.6.4", "0.6.3", Stable, MacApp, OLDER),
        // An older build under its own version, and the running one again.
        ("0.6.2", "0.6.3", Stable, MacApp, OLDER),
        ("0.6.3", "0.6.3", Stable, MacApp, NEWER),
        // A nightly on stable, as itself and under a stable version.
        ("0.6.4-nightly.1", "0.6.3", Stable, MacApp, NIGHTLY),
        ("0.6.4", "0.6.3", Stable, MacApp, NIGHTLY),
        // The Mac's file where an AppImage belongs.
        ("0.6.3", "0.6.2", Stable, AppImage, NEWER),
        // No version signed, and a signed version altered.
        ("0.6.3", "0.6.2", Stable, MacApp, UNNAMED),
        ("0.6.3", "0.6.2", Stable, MacApp, (NEWER.0, OLDER.1)),
    ] {
        let offered = offer(claimed, running, channel, product, signed).await;
        assert!(
            offered.is_err(),
            "{claimed} over {running} {product:?} {signed:?}"
        );
    }
}

#[tokio::test]
async fn zstd_mac_archive_verifies_signature_and_rejects_tampering_or_substitution() {
    use Channel::{Nightly, Stable};
    use Product::{MacApp, MacAppZst};
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();

    let valid_zst = SignedBlob {
        key: ZST_KEY,
        body: ZST_BUILD,
        sig_line: ZST_SIGNATURE,
    };

    assert_eq!(
        offer_with(
            SignedBlob { ..valid_zst },
            "0.6.11",
            "0.6.10",
            Stable,
            MacAppZst,
            ZST_NEWER
        )
        .await,
        Ok(())
    );
    assert_eq!(
        offer_with(
            SignedBlob { ..valid_zst },
            "0.6.12-nightly.1",
            "0.6.11",
            Nightly,
            MacAppZst,
            ZST_NIGHTLY
        )
        .await,
        Ok(())
    );

    // Tampered payload bytes must fail signature verification.
    assert!(offer_with(
        SignedBlob {
            body: b"zstd-updater-tampered-payload",
            ..valid_zst
        },
        "0.6.11",
        "0.6.10",
        Stable,
        MacAppZst,
        ZST_NEWER
    )
    .await
    .is_err());

    // Wrong key must fail.
    assert!(offer_with(
        SignedBlob {
            key: KEY,
            ..valid_zst
        },
        "0.6.11",
        "0.6.10",
        Stable,
        MacAppZst,
        ZST_NEWER
    )
    .await
    .is_err());

    // Cross-format substitution (.tar.gz signature offered for MacAppZst or vice versa) must fail.
    assert!(offer_with(
        SignedBlob { ..valid_zst },
        "0.6.11",
        "0.6.10",
        Stable,
        MacAppZst,
        ZST_WRONG_FILE_GZ
    )
    .await
    .is_err());
    assert!(offer_with(
        SignedBlob { ..valid_zst },
        "0.6.11",
        "0.6.10",
        Stable,
        MacApp,
        ZST_NEWER
    )
    .await
    .is_err());

    // Production fetch_verified must reject plaintext loopback HTTP before touching the network.
    let folder = tempfile::tempdir().unwrap();
    let loopback_err = fetch_verified(
        &Update {
            product: MacAppZst,
            version: Version::parse("0.6.11").unwrap(),
            running: Version::parse("0.6.10").unwrap(),
            channel: Stable,
        },
        &Asset {
            signature: "unused".into(),
            url: "http://127.0.0.1:1/Sikemux.app.tar.zst".into(),
            zst: None,
        },
        &PublicKey::from_base64(ZST_KEY).unwrap(),
        &folder.path().join("unused"),
        |_, _| {},
    )
    .await
    .expect_err("production fetch_verified must reject loopback http");
    assert!(loopback_err.contains("https"), "{loopback_err}");

    // Nightly zst archive on stable channel must fail.
    assert!(offer_with(
        SignedBlob { ..valid_zst },
        "0.6.12-nightly.1",
        "0.6.11",
        Stable,
        MacAppZst,
        ZST_NIGHTLY
    )
    .await
    .is_err());
}
