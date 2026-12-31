//! Fault-injection matrix for `irui-autoupdate` manifest parsing, timestamp
//! validation, channel parsing, and SHA-256 verification (List 2 Section C).

use irui_autoupdate::{parse_release, parse_rfc3339_utc, verify_sha256, Channel};

#[test]
fn parse_release_rejects_malformed_and_wrong_channel_feeds() {
    let cases = [
        ("", Channel::Stable),
        ("{}", Channel::Stable),
        ("not-json", Channel::Stable),
        (r#"{"version":"not-semver"}"#, Channel::Stable),
        (
            r#"{
                "version":"1.2.3",
                "channel":"beta",
                "format":"archive",
                "url":"https://example.invalid/app-1.2.3.tar.gz",
                "signature":"invalid",
                "sha256":"0000000000000000000000000000000000000000000000000000000000000000"
            }"#,
            Channel::Stable,
        ),
    ];
    for (raw, channel) in cases {
        assert!(
            parse_release(raw, channel).is_err(),
            "expected error for channel={channel:?} raw={raw}"
        );
    }
}

#[test]
fn rfc3339_parser_rejects_invalid_dates_and_accepts_valid_utc() {
    assert!(parse_rfc3339_utc("2026-12-30T08:00:00Z").is_ok());
    for bad in [
        "",
        "2026-13-01T00:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-12-30T25:00:00Z",
        "2026-12-30",
        "not-a-date",
    ] {
        assert!(parse_rfc3339_utc(bad).is_err(), "expected Err for {bad}");
    }
}

#[test]
fn sha256_verification_rejects_tampered_payload_and_bad_hex() {
    let data = b"irui-release-artifact";
    let expected = irui_autoupdate::atomic::sha256_hex(data);
    assert!(verify_sha256(data, &expected).is_ok());

    let tampered = b"irui-release-artifacX";
    assert!(verify_sha256(tampered, &expected).is_err());
    assert!(verify_sha256(data, "not-a-hash").is_err());
    assert!(verify_sha256(data, "").is_err());
}

#[test]
fn channel_parser_accepts_only_known_channels() {
    assert_eq!("stable".parse::<Channel>().unwrap(), Channel::Stable);
    assert_eq!("beta".parse::<Channel>().unwrap(), Channel::Beta);
    assert_eq!("nightly".parse::<Channel>().unwrap(), Channel::Nightly);
    assert!("canary".parse::<Channel>().is_err());
    assert!("".parse::<Channel>().is_err());
}
