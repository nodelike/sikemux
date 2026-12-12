use super::*;

fn host(manifest: &str) -> Host {
    let manifest = plugged::manifest::Manifest::from_json(manifest).expect("a manifest");
    let spec = manifest.code_host.expect("a code host");
    Host {
        plugin: "sikemux.test",
        spec: Box::leak(Box::new(spec)),
    }
}

fn compare(host: &Host, server: &str, slug: &str, branch: &str) -> Result<String, String> {
    let (owner, name) = slug.rsplit_once('/').expect("owner/name");
    let repo = RemoteRepo {
        host: server.to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    };
    compare_address(host.spec, &repo, branch)
}

#[test]
fn commit_waits_for_in_flight_siblings_after_startup_failure() {
    let labeler_url = "https://github.com/nodelike/sikemux/actions/runs/48748900927";
    let labeler = json!({
        "name": "Labeler",
        "status": "completed",
        "conclusion": "startup_failure",
        "url": labeler_url,
    });
    let ci_running = json!({
        "name": "CI",
        "status": "in_progress",
        "conclusion": null,
        "url": "https://github.com/nodelike/sikemux/actions/runs/48748900928",
    });
    let mobile_queued = json!({
        "name": "Mobile CI",
        "status": "queued",
        "conclusion": null,
    });
    let credits_pending = json!({
        "name": "Credits",
        "status": "pending",
        "conclusion": null,
    });

    let checks = verdict(
        &[
            labeler.clone(),
            ci_running,
            mobile_queued.clone(),
            credits_pending,
        ],
        &[Some(Conclusion::Failed), None, None, None],
        &[],
    );
    assert!(matches!(
        checks,
        Checks::Running {
            ref workflow,
            running: true,
            ..
        } if workflow == "CI"
    ));

    for status in [
        "queued",
        "pending",
        "waiting",
        "requested",
        "action_required",
    ] {
        let sibling = json!({ "name": "Mobile CI", "status": status, "conclusion": null });
        let checks = verdict(
            &[labeler.clone(), sibling],
            &[Some(Conclusion::Failed), None],
            &[],
        );
        assert!(
            matches!(
                checks,
                Checks::Running {
                    ref workflow,
                    running: false,
                    ..
                } if workflow == "Mobile CI"
            ),
            "expected Running(running: false) for sibling status `{status}`"
        );
    }

    let completed_without_conclusion = json!({
        "name": "CI",
        "status": "completed",
        "conclusion": null,
    });
    let checks = verdict(
        &[labeler.clone(), completed_without_conclusion],
        &[Some(Conclusion::Failed), None],
        &[],
    );
    assert!(matches!(
        checks,
        Checks::Running {
            ref workflow,
            running: false,
            ..
        } if workflow == "CI"
    ));

    let ci_passed = json!({ "name": "CI", "status": "completed", "conclusion": "success" });
    let mobile_passed =
        json!({ "name": "Mobile CI", "status": "completed", "conclusion": "success" });
    let credits_passed =
        json!({ "name": "Credits", "status": "completed", "conclusion": "success" });
    let checks = verdict(
        &[
            labeler.clone(),
            ci_passed.clone(),
            mobile_passed.clone(),
            credits_passed,
        ],
        &[
            Some(Conclusion::Failed),
            Some(Conclusion::Passed),
            Some(Conclusion::Passed),
            Some(Conclusion::Passed),
        ],
        &[],
    );
    assert!(matches!(
        checks,
        Checks::Failed(ref lines) if lines == &format!("Labeler: startup_failure {labeler_url}")
    ));

    let ci_failed = json!({ "name": "CI", "status": "completed", "conclusion": "failure" });
    let checks = verdict(
        &[labeler, ci_failed, mobile_passed],
        &[
            Some(Conclusion::Failed),
            Some(Conclusion::Failed),
            Some(Conclusion::Passed),
        ],
        &[],
    );
    assert!(matches!(
        checks,
        Checks::Failed(ref lines)
            if lines.contains("Labeler: startup_failure") && lines.contains("CI: failure")
    ));

    let checks = verdict(
        &[ci_passed.clone(), mobile_queued],
        &[Some(Conclusion::Passed), None],
        &[],
    );
    assert!(matches!(
        checks,
        Checks::Running {
            ref workflow,
            running: false,
            ..
        } if workflow == "Mobile CI"
    ));

    let ends = [Some(Conclusion::Passed), Some(Conclusion::Passed)];
    let checks = verdict(&[ci_passed.clone(), ci_passed], &ends, &[]);
    assert!(matches!(checks, Checks::Passed));
}

#[test]
fn a_run_the_push_did_not_start_says_nothing_of_its_commit() {
    let sha = "26a6b52066857907fbc812878526edb9a0459ae7";
    let run = |id: &str, event: &str, path: &str, conclusion: &str| {
        json!({
            "id": id, "name": path, "sha": sha, "branch": "main", "event": event,
            "path": path, "status": "completed", "conclusion": conclusion,
        })
    };
    let dependabot = "dynamic/dependabot/dependabot-updates";
    let ci = ".github/workflows/ci.yml";
    let listed = [
        run("45324290334", "dynamic", dependabot, "failure"),
        run("45324284287", "dynamic", dependabot, "failure"),
        run(
            "45324251150",
            "workflow_run",
            ".github/workflows/nightly.yml",
            "skipped",
        ),
        run(
            "45324251240",
            "workflow_run",
            ".github/workflows/mobile-release.yml",
            "cancelled",
        ),
        run("45324238742", "push", ci, "cancelled"),
    ];
    let checks = that_check(listed.iter(), sha, &[]);
    let ids: Vec<_> = checks.iter().map(|run| run["id"].as_str()).collect();
    assert_eq!(ids, [Some("45324238742")]);
}

#[test]
fn pull_request_urls_only_point_at_known_hosts() {
    let github = host(include_str!("../../../../../plugins/github/manifest.json"));
    let bitbucket = host(include_str!(
        "../../../../../plugins/bitbucket/manifest.json"
    ));
    let gitlab = host(include_str!("../../../../../plugins/gitlab/manifest.json"));
    assert_eq!(
        compare(&github, "github.com", "nodelike/sikemux", "feat/x").as_deref(),
        Ok("https://github.com/nodelike/sikemux/compare/feat/x?expand=1")
    );
    assert_eq!(
        compare(&bitbucket, "bitbucket.org", "team/app", "feat/x").as_deref(),
        Ok("https://bitbucket.org/team/app/pull-requests/new?source=feat%2Fx")
    );
    assert_eq!(
        compare(&gitlab, "gitlab.com", "team/app", "feat/x").as_deref(),
        Ok("https://gitlab.com/team/app/-/merge_requests/new?merge_request%5Bsource_branch%5D=feat%2Fx")
    );
    assert_eq!(
        compare(&gitlab, "gitlab.acme.dev", "platform/payments/billing-api", "fix").as_deref(),
        Ok("https://gitlab.acme.dev/platform/payments/billing-api/-/merge_requests/new?merge_request%5Bsource_branch%5D=fix")
    );
    assert_eq!(
        compare(&github, "github.com", "o/r", "a#b?c d").as_deref(),
        Ok("https://github.com/o/r/compare/a%23b%3Fc%20d?expand=1")
    );
    assert!(github.public("github.com") && bitbucket.public("bitbucket.org"));
    assert!(gitlab.public("gitlab.com") && gitlab.public("gitlab.acme.dev"));
    for server in ["github.com.evil.test", "evil.test", "evilgitlab.com"] {
        for host in [&github, &bitbucket, &gitlab] {
            assert!(!host.public(server), "{server}");
        }
    }
}
