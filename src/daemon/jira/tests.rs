use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{body::Bytes, server::conn::http1, service::service_fn, Response};
use hyper_util::rt::TokioIo;
use std::{collections::VecDeque, convert::Infallible, sync::Mutex};

fn field() -> Value {
    json!({"name":"Actual Story Points","id":"customfield_10111","schema":{"type":"number"}})
}

type Step = (&'static str, u16, Value);
fn catalog(visible: Value, global: Value) -> Vec<Step> {
    vec![
        (
            "GET /project/CANOE",
            200,
            json!({"key":"CANOE","id":"10000","style":"next-gen",
            "issueTypes":[{"name":"Epic","id":"1"},{"name":"Task","id":"2"}]}),
        ),
        ("GET /field", 200, visible),
        (
            "GET /field/search?type=custom&query=Actual%20Story%20Points",
            200,
            json!({"isLast":true,"values":global}),
        ),
    ]
}

fn verified() -> [Step; 2] {
    let page = json!({"values":[{"fieldId":"customfield_10111"}]});
    [
        (
            "GET /projects/fields?projectId=10000&workTypeId=1&fieldId=customfield_10111",
            200,
            page.clone(),
        ),
        (
            "GET /projects/fields?projectId=10000&workTypeId=2&fieldId=customfield_10111",
            200,
            page,
        ),
    ]
}

async fn simulate(steps: Vec<Step>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api {
        client: Client::builder().no_proxy().build().unwrap(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        email: "",
        token: "test-token",
    };
    let steps = Mutex::new(VecDeque::from(steps));
    let service = service_fn(|request: hyper::Request<hyper::body::Incoming>| async {
        let (expected, status, response) = steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        assert_eq!(format!("{} {}", request.method(), request.uri()), expected);
        assert_eq!(request.headers()["authorization"], "Bearer test-token");
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        if expected == "POST /field" {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["name"], "Actual Story Points");
            assert_eq!(
                body["searcherKey"],
                "com.atlassian.jira.plugin.system.customfieldtypes:exactnumber"
            );
            assert_eq!(
                body["type"],
                "com.atlassian.jira.plugin.system.customfieldtypes:float"
            );
        }
        if expected == "PUT /field/association" {
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({
                    "associationContexts":[{"identifier":10000,"type":"PROJECT_ID"}],
                    "fields":[{"identifier":"customfield_10111","type":"FIELD_ID"}]
                })
            );
        }
        Ok::<_, Infallible>(
            Response::builder()
                .status(status)
                .body(Full::new(Bytes::from(response.to_string())))
                .unwrap(),
        )
    });
    let server = async {
        let (stream, _) = listener.accept().await.unwrap();
        http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .await
            .unwrap();
    };
    let fields = StoryPoints::default();
    let result = tokio::select! {
        outcome = api.ensure_field(&fields) => outcome,
        () = server => panic!("connection closed before setup finished"),
    };
    assert!(steps.lock().unwrap().is_empty(), "missing Jira request");
    result
}

#[tokio::test]
async fn creates_numeric_field_associates_and_verifies_both_work_types() {
    let mut steps = catalog(json!([]), json!([]));
    steps.push(("POST /field", 201, field()));
    steps.push((verified()[0].0, 200, json!({"values":[]})));
    steps.push(("PUT /field/association", 204, json!(null)));
    steps.push((verified()[0].0, 200, json!({"values":[]})));
    steps.extend(verified());
    simulate(steps).await.unwrap();
}

#[tokio::test]
async fn reuses_project_or_site_field_without_writes() {
    for visible in [json!([]), json!([field()])] {
        let mut steps = catalog(visible, json!([field()]));
        steps.extend(verified());
        simulate(steps).await.unwrap();
    }
    let mut local = field();
    local["scope"] = json!({"type":"PROJECT","project":{"id":"10000"}});
    let mut steps = catalog(json!([local]), json!([]));
    steps.extend(verified());
    simulate(steps).await.unwrap();
}

#[tokio::test]
async fn refuses_conflicts_and_never_retries_uncertain_creation() {
    let mut other = field();
    other["id"] = json!("customfield_10112");
    assert!(simulate(catalog(json!([field()]), json!([other])))
        .await
        .is_err());
    for (key, value) in [
        ("schema", json!({"type":"string"})),
        ("scope", json!({"project":{"id":"42"}})),
        ("id", json!("customfield_10016")),
    ] {
        let mut incompatible = field();
        incompatible[key] = value;
        assert!(simulate(catalog(json!([incompatible]), json!([])))
            .await
            .is_err());
    }
    for status in [403, 500] {
        let mut steps = catalog(json!([]), json!([]));
        steps.push(("POST /field", status, json!({})));
        assert!(simulate(steps).await.is_err());
    }
}

#[test]
fn jira_rest_token_is_host_only_and_separate_from_mcp_and_organization_credentials() {
    let mut env = Environment::from([
        ("ATLASSIAN_API_TOKEN".into(), "jira".into()),
        ("ATLASSIAN_ADMIN_TOKEN".into(), "org".into()),
        ("ATLASSIAN_MCP_TOKEN".into(), "worker".into()),
    ]);
    assert_eq!(take_api_token(&mut env), Some("jira".into()));
    assert_eq!(
        env,
        Environment::from([(TOKEN_ENV.into(), "worker".into())])
    );
    env.insert(API_TOKEN_ENV.into(), OsString::new());
    assert_eq!(take_api_token(&mut env), None);
}

#[test]
fn setup_requires_enabled_writable_jira_and_default_actual_name() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let source = format!(
        "[owner]\nslack_user='UOWNER'\n[slack]\nworkspace='TTEAM'\nchannels=['CROOM']\n\
         [machines.local.workspaces]\nproject='{}'\n[machines.local.policy]\n\
         mode='write'\nnetwork=['mcp.atlassian.com']",
        project.display()
    );
    let mut config = crate::config::loader::parse(
        &source,
        &dir.path().join("config.toml"),
        &crate::config::LoadContext {
            home: dir.path().into(),
            uid: 1,
            runtime_dir: None,
            protected: vec![],
        },
    )
    .unwrap();
    assert!(!enabled(&config));
    config.jira.enabled = true;
    assert!(enabled(&config));
    config.jira.story_points.actual = "customfield_10222".into();
    assert!(!enabled(&config));
    config.jira.story_points = StoryPoints::default();
    config.machines.machines[0].workspaces[0].policy.mode = "read-only".into();
    assert!(!enabled(&config));
}
