use super::*;

#[test]
fn endpoint_uses_verified_https_and_loopback_only_http() {
    let mut profile = ConnectionProfile::new("local", EngineKind::RabbitMq);
    assert_eq!(
        endpoint(&profile).unwrap().as_str(),
        "https://127.0.0.1:15671/"
    );
    assert!(profile.read_only);
    profile.tls_mode = TlsMode::Disable;
    for host in [
        "localhost:80",
        "outside.invalid",
        "localhost.invalid",
        "a@localhost",
        "https://localhost",
        "localhost/path",
    ] {
        profile.host = host.into();
        assert!(endpoint(&profile).is_err());
    }
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        profile.host = host.into();
        assert_eq!(endpoint(&profile).unwrap().scheme(), "http");
    }
    profile.uri = Some("http://localhost/override".into());
    assert!(endpoint(&profile).is_err());
}

#[test]
fn namespaces_and_contexts_cannot_override_the_authority_or_resource() {
    for (engine, scopes) in [
        (
            EngineKind::Kubernetes,
            ["../admin", "-dev", "two words", "other?x=1"],
        ),
        (
            EngineKind::Jenkins,
            ["../admin", "%2e%2e", "https://a", "/a?x=1"],
        ),
        (EngineKind::RabbitMq, ["", "..", ".", "\r\n"]),
    ] {
        let mut profile = ConnectionProfile::new("local", engine);
        for scope in scopes {
            profile.database = scope.into();
            assert!(endpoint(&profile).is_err());
        }
    }
}
