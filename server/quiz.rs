//! Attended quiz entry keeps the password transient and grants only one assignment.
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use rand::distr::{Alphanumeric, SampleString};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::error::{AppError, AppResult};
use crate::ipfilter::extract_ip;
use crate::lti::{
    LtiState, escape_xml, form_first, is_instructor_role, launch_identifier,
    validate_oauth_signature,
};
use crate::proto::AssignmentKey;
use crate::sessions::{create_session, session_key_hash};
use crate::signatures::{escape, hmac_sha256_base64};
use crate::store::UserRow;
use crate::timeutil::db_time;

#[derive(Clone, Debug)]
pub struct QuizScope {
    pub key_hash: String,
    pub station_ip: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Context {
    pub course: String,
    pub problem_set: String,
}

// JSON arrays delimit every input, and purpose labels separate otherwise identical tags.
fn payload(purpose: &str, context: &Context, password: &str) -> AppResult<Vec<u8>> {
    Ok(serde_json::to_vec(&("codegrinder:quiz:v1", purpose, context, password))?)
}
fn tag(secret: &str, purpose: &str, context: &Context, password: &str) -> AppResult<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|err| AppError::Internal(format!("invalid HMAC key: {err}")))?;
    mac.update(&payload(purpose, context, password)?);
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}
fn verify(secret: &str, purpose: &str, context: &Context, password: &str, signature: &str) -> bool {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(signature) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    let Ok(payload) = payload(purpose, context, password) else { return false };
    mac.update(&payload);
    mac.verify_slice(&bytes).is_ok()
}
fn random_id() -> String {
    Alphanumeric.sample_string(&mut rand::rng(), 32)
}

pub fn router(state: LtiState) -> Router {
    Router::new()
        .route("/lti/picker", post(picker_launch))
        .route("/quiz/configure", post(configure))
        .route("/quiz/connect", get(connector).post(redeem))
        .with_state(state)
}

// The logger preserves repeated and non-UTF8 header values without logging POST bodies.
pub fn log_headers(
    config: &crate::config::ServerConfig,
    stage: &str,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> AppResult<()> {
    let path = std::env::var_os("CODEGRINDER_QUIZ_LOG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.sqlite3_path.with_file_name("quiz-headers.jsonl"));
    let values: Vec<_> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), STANDARD.encode(value.as_bytes())))
        .collect();
    let record = serde_json::json!({"at": Utc::now(), "stage": stage, "peer": peer.to_string(),
        "station_ip": extract_ip(headers, Some(peer)), "headers_base64": values});
    let mut file = OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
    let mut bytes = serde_json::to_vec(&record)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    Ok(())
}

pub fn station(state: &LtiState, peer: SocketAddr, headers: &HeaderMap) -> AppResult<String> {
    // Only the local reverse proxy may assert forwarded station identities.
    if !peer.ip().is_loopback() {
        return Err(AppError::Forbidden("quiz entry requires the local proxy".into()));
    }
    let raw = extract_ip(headers, Some(peer))
        .ok_or_else(|| AppError::Forbidden("station address is missing".into()))?;
    let ip: IpAddr =
        raw.parse().map_err(|_| AppError::Forbidden("invalid station address".into()))?;
    if !state.ip_filter.enabled() || !state.ip_filter.allows(&ip.to_string()) {
        return Err(AppError::Forbidden(
            "quiz access is restricted to approved testing-center stations".into(),
        ));
    }
    Ok(ip.to_string())
}

fn form(body: &[u8]) -> BTreeMap<String, Vec<String>> {
    form_urlencoded::parse(body).fold(BTreeMap::new(), |mut out, (k, v)| {
        out.entry(k.into_owned()).or_default().push(v.into_owned());
        out
    })
}
fn link_tag(parameters: &BTreeMap<String, Vec<String>>) -> AppResult<String> {
    let values = parameters.get("tag").filter(|values| values.len() == 1).ok_or_else(|| {
        AppError::BadRequest(
            "quiz link requires one tag; recreate older links with the picker".into(),
        )
    })?;
    let value = &values[0];
    if value.len() != 43 || URL_SAFE_NO_PAD.decode(value).is_err() {
        return Err(AppError::BadRequest("invalid quiz link tag".into()));
    }
    Ok(value.clone())
}
fn hidden(name: &str, value: &str) -> String {
    format!("<input type=hidden name=\"{}\" value=\"{}\">", escape_xml(name), escape_xml(value))
}
const RECOVERY: &str = "<p>Note: if you do not have the six-digit code or it has expired:</p><ol><li>Close the LockDown Browser</li><li>Open Canvas in a regular browser</li><li>Click on the assignment that is paired with this quiz</li><li>Copy the 6-digit code</li><li>Return to the LockDown Browser and re-enter the quiz</li></ol>";
fn page(title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>{}</title><style>body{{font:1.2rem system-ui;max-width:48rem;margin:3rem auto;padding:1rem}}label,input,select,button{{display:block;margin:.7rem 0;font:inherit}}input,select{{max-width:100%}}code{{font-size:3rem;letter-spacing:.2em}}textarea{{width:100%;height:6rem}}</style><main>{body}</main></html>",
        escape_xml(title)
    );
    ([(header::CACHE_CONTROL, "no-store"), (header::REFERRER_POLICY, "no-referrer")], Html(html))
        .into_response()
}
// Canvas picker pages share styling without changing student check-in pages.
fn picker_page(title: &str, body: &str) -> Response {
    page(title, &format!("<style>{}</style>{body}", include_str!("picker.css")))
}

fn quiz_setup(config: &crate::config::ServerConfig, connector: &str) -> String {
    let ip_filter = if config.ip_filter.whitelist.is_empty() {
        String::new()
    } else {
        format!(
            "<p>Select <strong>Filter IP Addresses</strong> and enter: <code>{}</code></p>",
            escape_xml(&config.ip_filter.whitelist.join(","))
        )
    };
    include_str!("quiz-setup.html")
        .replace("<!-- ip-filter -->", &ip_filter)
        .replace("<!-- connector -->", &escape_xml(connector))
        .replace("<!-- hostname -->", &escape_xml(&config.hostname))
}
fn response(result: AppResult<Response>) -> Response {
    match result {
        Ok(r) => r,
        Err(e) => {
            if e.status_code().is_server_error() {
                crate::logging::record("ERROR", "quiz_failed", format_args!("error={e:?}"));
                return (
                    e.status_code(),
                    "Quiz entry failed. Contact the testing-center attendant.",
                )
                    .into_response();
            }
            (e.status_code(), e.to_string()).into_response()
        }
    }
}

// Picker state is signed, short-lived, and contains only the trusted course/return URL.
#[derive(Serialize, Deserialize)]
struct PickerState {
    course: String,
    return_url: String,
    consumer_key: String,
    data: String,
    expires: i64,
}
async fn picker_launch(State(state): State<LtiState>, body: Bytes) -> Response {
    let result = async {
        let f = form(&body);
        validate_oauth_signature("POST", &format!("https://{}/lti/picker",state.config.hostname), &f, &state.config.lti_secret)?;
        if !is_instructor_role(&form_first(&f,"roles"))? { return Err(AppError::Forbidden("the picker requires a course instructor".into())); }
        let return_url = form_first(&f,"content_item_return_url");
        if !return_url.starts_with("https://") { return Err(AppError::BadRequest("missing secure Canvas content-item return URL".into())); }
        let course = launch_identifier(&f,"context_id",false)?;
        // The signed launch supplies the return destination; submitted picker forms cannot replace it.
        let picker = PickerState { course, return_url, consumer_key: launch_identifier(&f,"oauth_consumer_key",false)?, data: form_first(&f,"data"), expires: Utc::now().timestamp()+1800 };
        let ticket = STANDARD.encode(serde_json::to_vec(&picker)?);
        let signature = hmac_sha256_base64(&state.config.session_secret, format!("quiz-picker:v1:{ticket}").as_bytes())?;
        let options = state.db.transaction(false, |conn| {
            let mut stmt=conn.prepare("SELECT problem_set_id, problem_set_note, problem_set_tags FROM problem_sets ORDER BY problem_set_id")?;
            let rows=stmt.query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?;
            let mut out=String::new();
            for row in rows {
                let (id,note,tags)=row?;
                out.push_str(&format!("<option value=\"{}\" data-tags=\"{}\">{} — {}</option>",escape_xml(&id),escape_xml(&tags),escape_xml(&id),escape_xml(&note)));
            }
            Ok(out)
        }).await?;
        // The catalog stays local to this dialog; the signed ticket still controls submission.
        let body = include_str!("picker.html")
            .replace("<!-- credentials -->", &format!("{}{}", hidden("ticket", &ticket), hidden("signature", &signature)))
            .replace("<!-- options -->", &options)
            .replace("<!-- consumer -->", &escape_xml(&picker.consumer_key));
        Ok(picker_page("Select a problem set", &body))
    }.await;
    response(result)
}

async fn configure(State(state): State<LtiState>, body: Bytes) -> Response {
    let result = async {
        let f=form(&body); let ticket=form_first(&f,"ticket");
        let expected=hmac_sha256_base64(&state.config.session_secret,format!("quiz-picker:v1:{ticket}").as_bytes())?;
        // Verify signed state using a MAC over the supplied tag to avoid timing-sensitive string comparison.
        if !constant_equal(&expected,&form_first(&f,"signature")) { return Err(AppError::Forbidden("invalid picker session".into())); }
        let picker: PickerState=serde_json::from_slice(&STANDARD.decode(&ticket).map_err(|_|AppError::BadRequest("invalid picker session".into()))?)?;
        if picker.expires <= Utc::now().timestamp() { return Err(AppError::Forbidden("picker session expired; reopen it from Canvas".into())); }
        let set=form_first(&f,"problem_set");
        let set_db=set.clone();
        let title = state.db.transaction(false,move |conn| {
            conn.query_row("SELECT problem_set_note FROM problem_sets WHERE problem_set_id=?",[set_db],|r|r.get::<_,String>(0)).optional()?.ok_or_else(|| AppError::BadRequest("unknown problem set".into()))
        }).await?;
        let mode=form_first(&f,"mode");
        if !matches!(mode.as_str(),"cli"|"web"|"exam"|"quiz") { return Err(AppError::BadRequest("invalid entry mode".into())); }
        let mut url=format!("https://{}/lti/problem_sets/{}/{}",state.config.hostname,mode,escape(&set));
        let mut instructions=String::new();
        if mode=="quiz" {
            let password=form_first(&f,"password");
            if password.is_empty() || password.len()>256 { return Err(AppError::BadRequest("enter the Canvas quiz password (up to 256 bytes)".into())); }
            let c=Context{course:picker.course.clone(),problem_set:set.clone()};
            url.push_str(&format!("?tag={}",tag(&state.config.session_secret,"assignment",&c,&password)?));
            let connector=format!("https://{}/quiz/connect?tag={}",state.config.hostname,tag(&state.config.session_secret,"connector",&c,&password)?);
            instructions=quiz_setup(&state.config, &connector);
        }
        let target = if mode == "cli" { "frame" } else { "window" };
        let items=serde_json::json!({"@context":"http://purl.imsglobal.org/ctx/lti/v1/ContentItem", "@graph":[{"@type":"LtiLinkItem","mediaType":"application/vnd.ims.lti.v1.ltilink","title":title,"url":url,"placementAdvice":{"presentationDocumentTarget":target}}]}).to_string();
        let mut fields=BTreeMap::from([("lti_message_type".into(),vec!["ContentItemSelection".into()]),("lti_version".into(),vec!["LTI-1p0".into()]),("content_items".into(),vec![items]),("oauth_consumer_key".into(),vec![picker.consumer_key]),("oauth_nonce".into(),vec![random_id()]),("oauth_timestamp".into(),vec![Utc::now().timestamp().to_string()]),("oauth_signature_method".into(),vec!["HMAC-SHA1".into()]),("oauth_version".into(),vec!["1.0".into()])]);
        if !picker.data.is_empty() { fields.insert("data".into(),vec![picker.data]); }
        let mut signed_fields = fields.clone();
        if let Some((_,query)) = picker.return_url.split_once('?') {
            for (name, values) in form(query.as_bytes()) { signed_fields.entry(name).or_default().extend(values); }
        }
        let signature=crate::passback::compute_oauth_signature("POST",&picker.return_url,&signed_fields,&state.config.lti_secret)?;
        fields.insert("oauth_signature".into(),vec![signature]);
        let inputs=fields.iter().map(|(k,v)|hidden(k,&v[0])).collect::<String>();
        let button = if mode == "quiz" { "Complete testing center quiz setup" } else { "Select this problem set" };
        let return_form = format!("<form id=canvas-return method=post action=\"{}\">{inputs}<button class=submit>{button}</button></form>", escape_xml(&picker.return_url));
        // Ordinary selections post the signed content item immediately; quiz setup waits for the instructor.
        if mode != "quiz" {
            return Ok(picker_page("Returning to Canvas", &format!("{return_form}<script>document.querySelector('#canvas-return').hidden = true; document.querySelector('#canvas-return').submit();</script>")));
        }
        Ok(picker_page("Testing center quiz setup", &instructions.replace("<!-- return-form -->", &return_form)))
    }.await;
    response(result)
}
fn constant_equal(a: &str, b: &str) -> bool {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(a.as_bytes()) else { return false };
    mac.update(b"compare");
    let value = mac.finalize().into_bytes();
    let Ok(mut other) = Hmac::<Sha256>::new_from_slice(b.as_bytes()) else { return false };
    other.update(b"compare");
    other.verify_slice(&value).is_ok()
}

// A launch never supplies a login token. Its displayed code is useful only with attended redemption.
pub fn prepare(
    conn: &Connection,
    key: &AssignmentKey,
    assignment_tag: &str,
    ip: &str,
) -> AppResult<String> {
    let now = Utc::now();
    conn.execute("INSERT INTO quiz_assignments VALUES (?,?,?,?) ON CONFLICT(user_id,course_id,problem_set_id) DO UPDATE SET assignment_tag=excluded.assignment_tag",params![key.user_id,key.course_id,key.problem_set_id,assignment_tag])?;
    let code = format!("{:06}", rand::rng().random_range(0..1_000_000));
    conn.execute("INSERT INTO quiz_entries(station_ip,quiz_code,user_id,course_id,problem_set_id,assignment_tag,entry_created_at,entry_expires_at) VALUES (?,?,?,?,?,?,?,?) ON CONFLICT(station_ip) DO UPDATE SET quiz_code=excluded.quiz_code,user_id=excluded.user_id,course_id=excluded.course_id,problem_set_id=excluded.problem_set_id,assignment_tag=excluded.assignment_tag,entry_created_at=excluded.entry_created_at,entry_expires_at=excluded.entry_expires_at,entry_attempts=0,entry_consumed_at=NULL",params![ip,code,key.user_id,key.course_id,key.problem_set_id,assignment_tag,db_time(now),db_time(now+Duration::minutes(15))])?;
    let identity = identity(conn, key)?;
    Ok(format!(
        "<h1>Testing-center quiz check-in</h1><pre>{}</pre><p>Write down this code, which must be used within 15 minutes:</p><code>{code}</code><ol><li>Close this browser</li><li>Open the Respondus LockDown Browser and log in to Canvas</li><li>Select the quiz that is paired with this assignment</li><li>The testing center attendant will enter the quiz password</li><li>As soon as you enter the quiz, click on the link to open CodeGrinder<ul><li>You will need to enter the 6-digit code</li><li>The testing center attendant will need to re-enter the quiz password</li></ul></li><li>Then you can complete the quiz in CodeGrinder</li></ol>",
        escape_xml(&identity)
    ))
}
fn identity(conn: &Connection, key: &AssignmentKey) -> AppResult<String> {
    conn.query_row("SELECT user_name,user_login,course_name,assignment_title FROM assignments NATURAL JOIN users NATURAL JOIN courses WHERE user_id=? AND course_id=? AND problem_set_id=?",params![key.user_id,key.course_id,key.problem_set_id],|r|Ok(format!("{} (D# {})\n{}\n{}",r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).map_err(Into::into)
}
pub fn preparation_page(body: &str) -> Response {
    page("Quiz check-in", body)
}

async fn connector(
    State(state): State<LtiState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    response(
        async {
            log_headers(&state.config, "connector", peer, &headers)?;
            station(&state, peer, &headers)?;
            let f = form(uri.query().unwrap_or_default().as_bytes());
            let fields = hidden("tag", &link_tag(&f)?);
            Ok(page(
                "Access the quiz in CodeGrinder",
                &format!(
                    "{}{}",
                    include_str!("quiz-connect.html").replace("<!-- fields -->", &fields),
                    RECOVERY
                ),
            ))
        }
        .await,
    )
}

async fn redeem(
    State(state): State<LtiState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    response(async {
        log_headers(&state.config, "redemption",peer,&headers)?; let ip=station(&state,peer,&headers)?;
        let f=form(&body); link_tag(&f)?; let config=state.config.clone();
        // Return validation failures as values so the transaction commits the attempt count.
        let result=state.db.transaction(true,move |conn| redeem_entry_detail(conn,&config,&ip,&f)).await?;
        let (key,session,identity)=match result { Ok(value) => value, Err(reason) => return Ok((axum::http::StatusCode::FORBIDDEN, page("Quiz entry failed", &format!("<h1>Quiz entry failed</h1><p><strong>{reason}</strong></p><p>Check the code and ask the attendant to check the quiz password. Reopen the CodeGrinder link in the quiz to try again.</p>{RECOVERY}"))).into_response()) };
        crate::logging::record("INFO", "user_session_created", format_args!("user={:?} course={:?} problem_set={:?} source=quiz_entry", key.user_id, key.course_id, key.problem_set_id));
        // A fragment avoids forwarding the bearer key in HTTP requests or referrers.
        let handoff=serde_json::json!({"session":session,"identity":identity}).to_string();
        let location=format!("/client/?assignment={}#quiz={}",escape(&format!("{}:{}:{}",key.user_id,key.course_id,key.problem_set_id)),escape(&handoff));
        Ok((axum::http::StatusCode::SEE_OTHER,[(header::LOCATION,location),(header::CACHE_CONTROL,"no-store".into()),(header::REFERRER_POLICY,"no-referrer".into())]).into_response())
    }.await)
}
#[cfg(test)]
fn redeem_entry(
    conn: &Connection,
    config: &crate::config::ServerConfig,
    ip: &str,
    f: &BTreeMap<String, Vec<String>>,
) -> AppResult<Option<(AssignmentKey, String, String)>> {
    Ok(redeem_entry_detail(conn, config, ip, f)?.ok())
}
fn redeem_entry_detail(
    conn: &Connection,
    config: &crate::config::ServerConfig,
    ip: &str,
    f: &BTreeMap<String, Vec<String>>,
) -> AppResult<Result<(AssignmentKey, String, String), &'static str>> {
    let now = Utc::now();
    let time = db_time(now);
    conn.execute(
        "DELETE FROM quiz_station_attempts WHERE datetime(attempt_window_end)<=datetime(?)",
        [&time],
    )?;
    conn.execute(
        "INSERT INTO quiz_station_attempts VALUES (?,?,0) ON CONFLICT(station_ip) DO NOTHING",
        params![ip, db_time(now + Duration::minutes(10))],
    )?;
    let attempts = conn.query_row(
        "SELECT station_attempts FROM quiz_station_attempts WHERE station_ip=?",
        [ip],
        |r| r.get::<_, i64>(0),
    )?;
    if attempts >= 20 {
        return Ok(Err("Too many attempts. Ask the attendant for help."));
    }
    conn.execute(
        "UPDATE quiz_station_attempts SET station_attempts=station_attempts+1 WHERE station_ip=?",
        [ip],
    )?;
    let pending=conn.query_row("SELECT user_id,course_id,problem_set_id,quiz_code,assignment_tag,datetime(entry_expires_at)<=datetime(?),entry_attempts,entry_consumed_at IS NOT NULL FROM quiz_entries WHERE station_ip=?",params![time,ip],|r|Ok((AssignmentKey{user_id:r.get(0)?,course_id:r.get(1)?,problem_set_id:r.get(2)?},r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,bool>(5)?,r.get::<_,i64>(6)?,r.get::<_,bool>(7)?))).optional()?;
    let Some((key, code, assignment_tag, expired, attempts, consumed)) = pending else {
        return Ok(Err("No code is available for this station."));
    };
    if expired {
        return Ok(Err("The code has expired."));
    }
    if consumed || attempts >= 5 {
        return Ok(Err("The code has already been used or has too many attempts."));
    }
    let c = Context { course: key.course_id.clone(), problem_set: key.problem_set_id.clone() };
    conn.execute(
        "UPDATE quiz_entries SET entry_attempts=entry_attempts+1 WHERE station_ip=?",
        [ip],
    )?;
    let password = form_first(f, "password");
    let bad_code = code != form_first(f, "code");
    let bad_password =
        !verify(&config.session_secret, "assignment", &c, &password, &assignment_tag)
            || !verify(&config.session_secret, "connector", &c, &password, &form_first(f, "tag"));
    match (bad_code, bad_password) {
        (true, true) => {
            return Ok(Err(
                "The code and/or password is wrong, or this quiz link does not match the assignment.",
            ));
        }
        (true, false) => return Ok(Err("The code is wrong.")),
        (false, true) => {
            return Ok(Err(
                "The password is wrong or this quiz link does not match the assignment.",
            ));
        }
        (false, false) => {}
    }
    // Availability uses the same authoritative policy view as workspace download.
    let ready=conn.query_row("SELECT download_available FROM accessible_assignment_policy WHERE viewer_user_id=? AND assignment_user_id=? AND course_id=? AND problem_set_id=?",params![key.user_id,key.user_id,key.course_id,key.problem_set_id],|r|r.get::<_,bool>(0))?;
    if !ready {
        return Ok(Err("This assignment is not available yet."));
    }
    conn.execute("UPDATE user_sessions SET session_revoked_at=? WHERE session_key_hash IN (SELECT session_key_hash FROM quiz_sessions WHERE station_ip=? OR (user_id=? AND course_id=? AND problem_set_id=?)) AND session_revoked_at IS NULL",params![time,ip,key.user_id,key.course_id,key.problem_set_id])?;
    let session =
        create_session(conn, &key.user_id, now, &config.sessions_expire, &config.session_secret)?;
    let hash = session_key_hash(&session.session_key, &config.session_secret)?;
    conn.execute(
        "INSERT INTO quiz_sessions VALUES (?,?,?,?,?,?)",
        params![hash, key.user_id, key.course_id, key.problem_set_id, assignment_tag, ip],
    )?;
    conn.execute(
        "UPDATE quiz_entries SET entry_consumed_at=? WHERE station_ip=?",
        params![time, ip],
    )?;
    Ok(Ok((key.clone(), session.session_key, identity(conn, &key)?)))
}

// Session checks repeat inside each workspace/save transaction, including final grade persistence.
pub fn require_access(conn: &Connection, actor: &UserRow, key: &AssignmentKey) -> AppResult<()> {
    if let Some(scope) = &actor.quiz_scope {
        let allowed=conn.query_row("SELECT EXISTS(SELECT 1 FROM quiz_sessions NATURAL JOIN user_sessions NATURAL JOIN quiz_assignments WHERE session_key_hash=? AND station_ip=? AND user_id=? AND course_id=? AND problem_set_id=? AND session_revoked_at IS NULL AND datetime(session_expires_at)>=datetime(?))",params![scope.key_hash,scope.station_ip,key.user_id,key.course_id,key.problem_set_id,db_time(Utc::now())],|r|r.get::<_,bool>(0))?;
        if !allowed {
            return Err(AppError::Forbidden(
                "quiz session does not authorize this assignment".into(),
            ));
        }
        return Ok(());
    }
    let blocked=conn.query_row("SELECT EXISTS(SELECT 1 FROM quiz_assignments WHERE user_id=? AND course_id=? AND problem_set_id=?) AND NOT EXISTS(SELECT 1 FROM user_courses WHERE user_id=? AND course_id=? AND is_instructor)",params![key.user_id,key.course_id,key.problem_set_id,actor.user_id,key.course_id],|r|r.get::<_,bool>(0))?;
    if blocked {
        return Err(AppError::Forbidden("this assignment requires attended quiz entry".into()));
    }
    Ok(())
}

pub fn load_scope(conn: &Connection, hash: &str, ip: Option<&str>) -> AppResult<Option<QuizScope>> {
    let station = conn
        .query_row("SELECT station_ip FROM quiz_sessions WHERE session_key_hash=?", [hash], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    match station {
        Some(station) if Some(station.as_str()) == ip => {
            Ok(Some(QuizScope { key_hash: hash.into(), station_ip: station }))
        }
        Some(_) => {
            Err(AppError::Forbidden("quiz session is bound to its testing-center station".into()))
        }
        None => Ok(None),
    }
}

pub async fn launch(
    state: LtiState,
    peer: SocketAddr,
    headers: HeaderMap,
    body: Bytes,
    set: String,
    uri: axum::http::Uri,
) -> Response {
    let diagnostic_form = form(&body);
    let diagnostic_set = set.clone();
    let result = async {
        log_headers(&state.config, "lti_launch", peer, &headers)?;
        let ip = station(&state, peer, &headers)?;
        let f = form(&body);
        let query = form(uri.query().unwrap_or_default().as_bytes());
        let assignment_tag = link_tag(&query)?;
        let c = Context { course: form_first(&f, "context_id"), problem_set: set.clone() };
        if c.course.is_empty() {
            return Err(AppError::BadRequest("missing Canvas course identity".into()));
        }
        validate_launch_signature(
            &state.config.lti_secret,
            &format!("https://{}{}", state.config.hostname, uri.path()),
            &f,
            &query,
        )?;
        let log_form = f.clone();
        let log_set = set.clone();
        let (body, update) = state
            .db
            .transaction(true, move |conn| {
                let update = crate::lti::update_launch(conn, &f, &set, true, Utc::now())?;
                let key = AssignmentKey {
                    user_id: form_first(&f, "user_id"),
                    course_id: c.course,
                    problem_set_id: set,
                };
                Ok((prepare(conn, &key, &assignment_tag, &ip)?, update))
            })
            .await?;
        update.log(&log_form, &log_set);
        Ok(preparation_page(&body))
    }
    .await;
    if let Err(err) = &result {
        crate::lti::log_launch_error(err, peer, "quiz", &diagnostic_set, &diagnostic_form);
    }
    response(result)
}

// Canvas's default LTI signer copies URL parameters into the body and signs each
// copied value once. Standards-compliant signers include both occurrences.
fn validate_launch_signature(
    secret: &str,
    url: &str,
    body: &BTreeMap<String, Vec<String>>,
    query: &BTreeMap<String, Vec<String>>,
) -> AppResult<()> {
    let mut standard = body.clone();
    let mut canvas = body.clone();
    let mut copied = false;
    for (name, values) in query {
        if name.starts_with("oauth_") {
            return Err(AppError::BadRequest("OAuth fields must be in the launch body".into()));
        }
        if let Some(posted) = body.get(name) {
            if posted != values {
                return Err(AppError::BadRequest(
                    "conflicting launch query and body values".into(),
                ));
            }
            copied = true;
        } else {
            canvas.insert(name.clone(), values.clone());
        }
        standard.entry(name.clone()).or_default().extend(values.clone());
    }
    match validate_oauth_signature("POST", url, &standard, secret) {
        Ok(()) => Ok(()),
        Err(_) if copied => validate_oauth_signature("POST", url, &canvas, secret),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{IpFilterConfig, ServerConfig};
    use crate::daycare::Commit;
    use crate::mutations::prepare_assignment_action;
    use crate::proto::{AssignmentDetail, RunAssignmentActionRequest};
    use crate::sessions::load_session_user_id;
    use crate::store;
    use std::path::PathBuf;

    fn config() -> ServerConfig {
        ServerConfig {
            hostname: "ta.example".into(),
            lti_secret: "lti".into(),
            session_secret: "server-only".into(),
            capacity: 1,
            problem_types: vec![],
            tool_name: "CodeGrinder".into(),
            tool_id: "codegrinder".into(),
            tool_description: "Exercises".into(),
            container_engine: "docker".into(),
            sqlite3_path: PathBuf::new(),
            sessions_expire: vec![],
            ip_filter: IpFilterConfig::default(),
        }
    }
    fn fixture() -> (Connection, AssignmentKey, Context, BTreeMap<String, Vec<String>>) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        conn.execute_batch(include_str!("../setup/schema.sql")).unwrap();
        conn.execute("INSERT INTO problem_sets(problem_set_id,problem_set_note,problem_set_tags,problem_set_created_at,problem_set_updated_at) VALUES ('set','Quiz','[]','2026-01-01','2026-01-01')",[]).unwrap();
        let form = BTreeMap::from_iter(
            [
                ("context_id", "course"),
                ("context_title", "Course"),
                ("context_label", "CS"),
                ("user_id", "student"),
                ("lis_person_name_full", "Student"),
                ("custom_canvas_user_login_id", "student"),
                ("roles", "Learner"),
                ("resource_link_title", "Quiz"),
                ("lis_result_sourcedid", "grade"),
                ("lis_outcome_service_url", "https://canvas.example/outcomes"),
                ("ext_outcome_data_values_accepted", "text"),
                ("oauth_consumer_key", "consumer"),
            ]
            .map(|(k, v)| (k.to_string(), vec![v.to_string()])),
        );
        crate::lti::update_launch(&conn, &form, "set", true, Utc::now()).unwrap();
        let key = AssignmentKey {
            user_id: "student".into(),
            course_id: "course".into(),
            problem_set_id: "set".into(),
        };
        let c = Context { course: "course".into(), problem_set: "set".into() };
        let f = entry(&conn, &key, &c);
        (conn, key, c, f)
    }
    fn entry(conn: &Connection, key: &AssignmentKey, c: &Context) -> BTreeMap<String, Vec<String>> {
        prepare(
            conn,
            key,
            &tag(&config().session_secret, "assignment", c, "secret password").unwrap(),
            "192.0.2.10",
        )
        .unwrap();
        let code: String =
            conn.query_row("SELECT quiz_code FROM quiz_entries", [], |r| r.get(0)).unwrap();
        BTreeMap::from([
            ("code".into(), vec![code]),
            ("password".into(), vec!["secret password".into()]),
            (
                "tag".into(),
                vec![tag(&config().session_secret, "connector", c, "secret password").unwrap()],
            ),
        ])
    }
    #[test]
    fn ordinary_sessions_cannot_read_or_save_quiz_workspaces_even_from_allowed_ips() {
        let (conn, key, _, _) = fixture();
        let actor = store::load_user_by_id(&conn, "student").unwrap();
        assert!(matches!(
            store::get_assignment(&conn, &actor, &key, true, true),
            Err(AppError::Forbidden(_))
        ));
        assert!(
            store::list_assignments(&conn, &actor, &[], false, AssignmentDetail::Summary, true)
                .unwrap()
                .is_empty()
        );
        let commit = Commit {
            assignment: Some(key),
            problem_id: "problem".into(),
            step: 1,
            ..Default::default()
        };
        assert!(matches!(
            crate::mutations::save_workspace_commit(&conn, &actor, &commit, true),
            Err(AppError::Forbidden(_))
        ));
        let request = RunAssignmentActionRequest {
            assignment: commit.assignment,
            problem_id: commit.problem_id,
            step: commit.step,
            action: "grade".into(),
            ..Default::default()
        };
        assert!(matches!(
            prepare_assignment_action(&conn, &actor, request, true, &["python".into()]),
            Err(AppError::Forbidden(_))
        ));
    }
    #[test]
    fn oauth_supports_canvas_copies_and_standard_query_parameters_without_accepting_conflicts() {
        let url = "https://ta.example/lti/problem_sets/quiz/set";
        let query: BTreeMap<String, Vec<String>> =
            BTreeMap::from([("tag".into(), vec!["signed-value".into()])]);
        let original = BTreeMap::from([
            ("context_id".into(), vec!["course".into()]),
            ("oauth_nonce".into(), vec!["nonce".into()]),
        ]);
        for copied in [false, true] {
            let mut body = original.clone();
            if copied {
                body.extend(query.clone());
            }
            let mut standard = body.clone();
            for (name, values) in &query {
                standard.entry(name.clone()).or_default().extend(values.clone());
            }
            let signature =
                crate::passback::compute_oauth_signature("POST", url, &standard, "secret").unwrap();
            body.insert("oauth_signature".into(), vec![signature]);
            validate_launch_signature("secret", url, &body, &query).unwrap();
        }
        let mut canvas = original;
        canvas.extend(query.clone());
        let signature =
            crate::passback::compute_oauth_signature("POST", url, &canvas, "secret").unwrap();
        canvas.insert("oauth_signature".into(), vec![signature]);
        validate_launch_signature("secret", url, &canvas, &query).unwrap();
        let altered = BTreeMap::from([("tag".into(), vec!["tampered".into()])]);
        assert!(validate_launch_signature("secret", url, &canvas, &altered).is_err());
        assert!(validate_launch_signature("wrong", url, &canvas, &query).is_err());
        assert!(
            validate_launch_signature("secret", "https://ta.example/other", &canvas, &query)
                .is_err()
        );
    }
    #[test]
    fn tags_are_url_safe_and_reject_padding_and_duplicate_parameters() {
        let (_, _, c, _) = fixture();
        let value = tag(&config().session_secret, "assignment", &c, "password").unwrap();
        assert_eq!(value.len(), 43);
        assert!(value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert_eq!(escape(&value), value);
        assert!(link_tag(&BTreeMap::from([("tag".into(), vec![value.clone()])])).is_ok());
        assert!(
            link_tag(&BTreeMap::from([("tag".into(), vec![value.clone(), value.clone()])]))
                .is_err()
        );
        assert!(link_tag(&BTreeMap::from([("tag".into(), vec![format!("{value}=")])])).is_err());
    }
    #[test]
    fn tags_bind_password_purpose_course_and_set() {
        let (_, _, c, _) = fixture();
        let secret = &config().session_secret;
        let signed = tag(secret, "assignment", &c, "password").unwrap();
        assert!(verify(secret, "assignment", &c, "password", &signed));
        assert!(!verify(secret, "connector", &c, "password", &signed));
        assert!(!verify(secret, "assignment", &c, "wrong", &signed));
        assert!(!verify("other server", "assignment", &c, "password", &signed));
        for altered in [
            Context { course: "other".into(), ..c.clone() },
            Context { problem_set: "other".into(), ..c.clone() },
        ] {
            assert!(!verify(secret, "assignment", &altered, "password", &signed));
        }
    }
    #[test]
    fn redemption_is_single_use_scoped_and_replacement_revokes_old_session() {
        let (conn, key, c, f) = fixture();
        let config = config();
        let ordinary = store::load_user_by_id(&conn, "student").unwrap();
        assert!(require_access(&conn, &ordinary, &key).is_err());
        let (_, session, _) = redeem_entry(&conn, &config, "192.0.2.10", &f).unwrap().unwrap();
        assert!(redeem_entry(&conn, &config, "192.0.2.10", &f).unwrap().is_none());
        assert!(load_session_user_id(&conn, &session, &config.session_secret, Utc::now()).is_ok());
        let hash = session_key_hash(&session, &config.session_secret).unwrap();
        assert!(load_scope(&conn, &hash, Some("192.0.2.11")).is_err());
        let mut actor = ordinary.clone();
        actor.quiz_scope = load_scope(&conn, &hash, Some("192.0.2.10")).unwrap();
        require_access(&conn, &actor, &key).unwrap();
        let other = AssignmentKey { problem_set_id: "other".into(), ..key.clone() };
        assert!(require_access(&conn, &actor, &other).is_err());
        let f = entry(&conn, &key, &c);
        require_access(&conn, &actor, &key).unwrap();
        redeem_entry(&conn, &config, "192.0.2.10", &f).unwrap().unwrap();
        assert!(load_session_user_id(&conn, &session, &config.session_secret, Utc::now()).is_err());
        assert!(require_access(&conn, &actor, &key).is_err());
    }
    #[test]
    fn rejects_wrong_ip_code_password_connector_context_expiry_and_exhausted_attempts() {
        let (conn, _, c, f) = fixture();
        let config = config();
        assert!(redeem_entry(&conn, &config, "192.0.2.11", &f).unwrap().is_none());
        for name in ["code", "password", "tag"] {
            let mut wrong = f.clone();
            wrong.insert(name.into(), vec!["wrong".into()]);
            assert!(redeem_entry(&conn, &config, "192.0.2.10", &wrong).unwrap().is_none());
        }
        let other = Context { course: "different".into(), ..c.clone() };
        let mut wrong = f.clone();
        wrong.insert(
            "tag".into(),
            vec![tag(&config.session_secret, "connector", &other, "secret password").unwrap()],
        );
        assert!(redeem_entry(&conn, &config, "192.0.2.10", &wrong).unwrap().is_none());
        conn.execute("UPDATE quiz_entries SET entry_expires_at='2000-01-01'", []).unwrap();
        assert!(redeem_entry(&conn, &config, "192.0.2.10", &f).unwrap().is_none());
        conn.execute("UPDATE quiz_entries SET entry_expires_at='2999-01-01',entry_attempts=5", [])
            .unwrap();
        assert!(redeem_entry(&conn, &config, "192.0.2.10", &f).unwrap().is_none());
    }
    #[test]
    fn redemption_reports_credential_failures_and_expiry() {
        let (conn, _, _, f) = fixture();
        let config = config();
        let lifetime: i64 = conn.query_row("SELECT CAST((julianday(entry_expires_at)-julianday(entry_created_at))*86400 AS INTEGER) FROM quiz_entries", [], |r| r.get(0)).unwrap();
        assert!((899..=900).contains(&lifetime));
        let mut wrong = f.clone();
        wrong.insert("code".into(), vec!["wrong".into()]);
        assert_eq!(
            redeem_entry_detail(&conn, &config, "192.0.2.10", &wrong).unwrap().unwrap_err(),
            "The code is wrong."
        );
        wrong = f.clone();
        wrong.insert("password".into(), vec!["wrong".into()]);
        assert!(
            redeem_entry_detail(&conn, &config, "192.0.2.10", &wrong)
                .unwrap()
                .unwrap_err()
                .contains("password")
        );
        conn.execute("UPDATE quiz_entries SET entry_expires_at='2000-01-01'", []).unwrap();
        assert_eq!(
            redeem_entry_detail(&conn, &config, "192.0.2.10", &f).unwrap().unwrap_err(),
            "The code has expired."
        );
    }
    #[test]
    fn reopening_preparation_does_not_reset_station_attempt_budget() {
        let (conn, key, c, mut f) = fixture();
        f.insert("password".into(), vec!["wrong".into()]);
        for _ in 0..20 {
            entry(&conn, &key, &c);
            assert!(redeem_entry(&conn, &config(), "192.0.2.10", &f).unwrap().is_none());
        }
        let valid = entry(&conn, &key, &c);
        assert!(redeem_entry(&conn, &config(), "192.0.2.10", &valid).unwrap().is_none());
    }
    #[test]
    fn removing_quiz_gate_never_promotes_a_quiz_session_to_ordinary() {
        let (conn, key, _, f) = fixture();
        let cfg = config();
        let (_, session, _) = redeem_entry(&conn, &cfg, "192.0.2.10", &f).unwrap().unwrap();
        conn.execute("DELETE FROM quiz_assignments", []).unwrap();
        let hash = session_key_hash(&session, &cfg.session_secret).unwrap();
        let mut actor = store::load_user_by_id(&conn, "student").unwrap();
        actor.quiz_scope = load_scope(&conn, &hash, Some("192.0.2.10")).unwrap();
        assert!(actor.quiz_scope.is_some());
        assert!(require_access(&conn, &actor, &key).is_err());
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use crate::config::{IpFilterConfig, ServerConfig};
    use crate::db::Db;
    use crate::ipfilter::IpFilter;
    use crate::lti::VersionPayload;
    use crate::sessions::LoginTokens;
    use crate::signatures::encode_params;
    use std::sync::Arc;

    async fn state() -> (tempfile::TempDir, LtiState) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quiz.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../setup/schema.sql")).unwrap();
        conn.execute("INSERT INTO problem_sets(problem_set_id,problem_set_note,problem_set_tags,problem_set_created_at,problem_set_updated_at) VALUES ('set','Quiz','[]','2026-01-01','2026-01-01')",[]).unwrap();
        let config = ServerConfig {
            hostname: "ta.example".into(),
            lti_secret: "lti".into(),
            session_secret: "server-only".into(),
            capacity: 1,
            problem_types: vec![],
            tool_name: "CodeGrinder".into(),
            tool_id: "codegrinder".into(),
            tool_description: "Exercises".into(),
            container_engine: "docker".into(),
            sqlite3_path: path.clone(),
            sessions_expire: vec![],
            ip_filter: IpFilterConfig { whitelist: vec!["192.0.2.0/24".into()] },
        };
        let state = LtiState {
            db: Db::open(&path).unwrap(),
            ip_filter: IpFilter::from_entries(&config.ip_filter.whitelist).unwrap(),
            config: Arc::new(config),
            login_tokens: Arc::new(LoginTokens::default()),
            version: VersionPayload {
                version: "3.1.0".into(),
                grind_version_required: "3.1.0".into(),
                grind_version_recommended: "3.1.0".into(),
            },
        };
        (directory, state)
    }
    async fn text(response: Response) -> String {
        String::from_utf8(
            axum::body::to_bytes(response.into_body(), 1_000_000).await.unwrap().to_vec(),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn picker_authenticates_instructor_and_returns_two_links_without_password() {
        let (_directory, state) = state().await;
        let mut f = BTreeMap::from_iter(
            [
                ("context_id", "course"),
                ("roles", "Instructor"),
                ("content_item_return_url", "https://canvas.example/return"),
                ("oauth_consumer_key", "consumer"),
            ]
            .map(|(k, v)| (k.into(), vec![v.into()])),
        );
        let signature = crate::passback::compute_oauth_signature(
            "POST",
            "https://ta.example/lti/picker",
            &f,
            &state.config.lti_secret,
        )
        .unwrap();
        f.insert("oauth_signature".into(), vec![signature]);
        state
            .db
            .transaction(true, |conn| {
                conn.execute(
                    "UPDATE problem_sets SET problem_set_tags=? WHERE problem_set_id='set'",
                    [r#"["consumer","C & C++"]"#],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let r = picker_launch(State(state.clone()), Bytes::from(encode_params(&f))).await;
        assert_eq!(r.status(), 200);
        let picker_html = text(r).await;
        assert!(!picker_html.contains("<h1>"));
        assert!(picker_html.contains("data-consumer=\"consumer\""));
        assert!(
            picker_html.contains("data-tags=\"[&quot;consumer&quot;,&quot;C &amp; C++&quot;]\"")
        );
        assert!(!picker_html.contains("<!-- options -->"));
        f.insert("roles".into(), vec!["Learner".into()]);
        f.remove("oauth_signature");
        let signature = crate::passback::compute_oauth_signature(
            "POST",
            "https://ta.example/lti/picker",
            &f,
            &state.config.lti_secret,
        )
        .unwrap();
        f.insert("oauth_signature".into(), vec![signature]);
        assert_eq!(
            picker_launch(State(state.clone()), Bytes::from(encode_params(&f))).await.status(),
            403
        );
        let picker = PickerState {
            course: "course".into(),
            return_url: "https://canvas.example/return?context=1".into(),
            consumer_key: "consumer".into(),
            data: "opaque-canvas-data".into(),
            expires: Utc::now().timestamp() + 600,
        };
        let ticket = STANDARD.encode(serde_json::to_vec(&picker).unwrap());
        let signature = hmac_sha256_base64(
            &state.config.session_secret,
            format!("quiz-picker:v1:{ticket}").as_bytes(),
        )
        .unwrap();
        let mut f = BTreeMap::from([
            ("ticket".into(), vec![ticket]),
            ("signature".into(), vec![signature]),
            ("problem_set".into(), vec!["set".into()]),
            ("mode".into(), vec!["quiz".into()]),
            ("password".into(), vec!["never-store-this-password".into()]),
        ]);
        let r = configure(State(state.clone()), Bytes::from(encode_params(&f))).await;
        assert_eq!(r.status(), 200);
        let html = text(r).await;
        assert!(html.contains("&quot;title&quot;:&quot;Quiz&quot;"));
        assert!(html.contains("&quot;presentationDocumentTarget&quot;:&quot;window&quot;"));
        assert!(html.contains("/quiz/set?tag="));
        assert!(html.contains("/quiz/connect?tag="));
        assert!(!html.contains("configuration="));
        assert!(!html.contains("problem_set="));
        assert!(html.contains("opaque-canvas-data"));
        assert!(!html.contains("never-store-this-password"));
        assert!(html.contains("Filter IP Addresses"));
        assert!(html.contains("192.0.2.0/24"));
        assert!(html.contains("<code>ta.example</code>"));
        assert!(html.contains("Complete testing center quiz setup"));
        assert!(!html.contains("document.querySelector('#canvas-return').submit()"));

        // Setup instructions reflect this installation, including an absent whitelist.
        let mut config = (*state.config).clone();
        config.ip_filter.whitelist = vec!["144.38.145.1/24".into(), "144.38.130.1/24".into()];
        assert!(
            quiz_setup(&config, "https://ta.example/quiz/connect?tag=test")
                .contains("144.38.145.1/24,144.38.130.1/24")
        );
        config.ip_filter.whitelist.clear();
        assert!(
            !quiz_setup(&config, "https://ta.example/quiz/connect?tag=test")
                .contains("Filter IP Addresses")
        );

        // Ordinary modes immediately return their signed content item to Canvas.
        for mode in ["cli", "web", "exam"] {
            f.insert("mode".into(), vec![mode.into()]);
            f.remove("password");
            let r = configure(State(state.clone()), Bytes::from(encode_params(&f))).await;
            assert_eq!(r.status(), 200);
            let html = text(r).await;
            assert!(html.contains("&quot;title&quot;:&quot;Quiz&quot;"));
            let target = if mode == "cli" { "frame" } else { "window" };
            assert!(
                html.contains(&format!(
                    "&quot;presentationDocumentTarget&quot;:&quot;{target}&quot;"
                ))
            );
            assert!(html.contains("document.querySelector('#canvas-return').submit()"));
            assert!(html.contains(&format!("/lti/problem_sets/{mode}/set")));
            assert!(html.contains("opaque-canvas-data"));
            assert!(html.contains("action=\"https://canvas.example/return?context=1\""));
            assert!(!html.contains("Steps to finish"));
        }
        f.insert("signature".into(), vec!["forged".into()]);
        assert_eq!(
            configure(State(state.clone()), Bytes::from(encode_params(&f))).await.status(),
            403
        );
        let tables: Vec<String> = state
            .db
            .transaction(false, |conn| {
                let mut s = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'quiz_%'",
                )?;
                Ok(s.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
            })
            .await
            .unwrap();
        assert_eq!(tables.len(), 4);
    }
    #[tokio::test]
    async fn signed_quiz_launch_creates_assignment_without_ordinary_login_and_records_headers() {
        let (_directory, state) = state().await;
        let c = Context { course: "course".into(), problem_set: "set".into() };
        let query = BTreeMap::from([(
            "tag".into(),
            vec![tag(&state.config.session_secret, "assignment", &c, "password").unwrap()],
        )]);
        let mut f = BTreeMap::from_iter(
            [
                ("context_id", "course"),
                ("context_title", "Course"),
                ("context_label", "CS"),
                ("user_id", "student"),
                ("lis_person_name_full", "Student"),
                ("custom_canvas_user_login_id", "student"),
                ("roles", "Learner"),
                ("resource_link_title", "Quiz"),
                ("lis_result_sourcedid", "grade"),
                ("lis_outcome_service_url", "https://canvas.example/outcomes"),
                ("ext_outcome_data_values_accepted", "text"),
                ("oauth_consumer_key", "consumer"),
            ]
            .map(|(k, v)| (k.into(), vec![v.into()])),
        );
        let mut signed = f.clone();
        signed.extend(query.clone());
        let signature = crate::passback::compute_oauth_signature(
            "POST",
            "https://ta.example/lti/problem_sets/quiz/set",
            &signed,
            &state.config.lti_secret,
        )
        .unwrap();
        f.insert("oauth_signature".into(), vec![signature]);
        // Canvas copies URL fields into the POST body but signs each value once.
        f.extend(query.clone());
        let uri: axum::http::Uri = format!(
            "/lti/problem_sets/quiz/set?{}",
            String::from_utf8(encode_params(&query)).unwrap()
        )
        .parse()
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", "192.0.2.10".parse().unwrap());
        headers.append("x-probe", "first".parse().unwrap());
        headers.append("x-probe", "second".parse().unwrap());
        let peer = "127.0.0.1:1400".parse().unwrap();
        let r = launch(
            state.clone(),
            peer,
            headers.clone(),
            Bytes::from(encode_params(&f)),
            "set".into(),
            uri.clone(),
        )
        .await;
        assert_eq!(r.status(), 200);
        let html = text(r).await;
        assert!(html.contains("Student"));
        assert!(html.contains("Course"));
        assert!(html.contains("Write down this code, which must be used within 15 minutes"));
        assert!(html.contains("Student (D# student)"));
        assert!(!html.contains("token="));
        let sessions: i64 = state
            .db
            .transaction(false, |conn| {
                Ok(conn.query_row("SELECT count(*) FROM user_sessions", [], |r| r.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(sessions, 0);
        let log =
            std::fs::read_to_string(state.config.sqlite3_path.with_file_name("quiz-headers.jsonl"))
                .unwrap();
        let record: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
        let probes: Vec<_> = record["headers_base64"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v[0] == "x-probe")
            .collect();
        assert_eq!(probes.len(), 2);
        // Concurrent HTTP redemptions contend for the same database write transaction.
        let code: String = state
            .db
            .transaction(false, |conn| {
                Ok(conn.query_row("SELECT quiz_code FROM quiz_entries", [], |r| r.get(0))?)
            })
            .await
            .unwrap();
        let mut redemption = query.clone();
        redemption.insert(
            "tag".into(),
            vec![tag(&state.config.session_secret, "connector", &c, "password").unwrap()],
        );
        redemption.insert("code".into(), vec![code]);
        redemption.insert("password".into(), vec!["password".into()]);
        let (first, second) = tokio::join!(
            redeem(
                State(state.clone()),
                ConnectInfo(peer),
                headers.clone(),
                Bytes::from(encode_params(&redemption))
            ),
            redeem(
                State(state.clone()),
                ConnectInfo(peer),
                headers.clone(),
                Bytes::from(encode_params(&redemption))
            )
        );
        let mut statuses = vec![first.status().as_u16(), second.status().as_u16()];
        statuses.sort();
        assert_eq!(statuses, vec![303, 403]);
        let success = if first.status().as_u16() == 303 { first } else { second };
        let location = success.headers()[header::LOCATION].to_str().unwrap();
        assert!(location.starts_with("/client/?assignment=student%3Acourse%3Aset#quiz="));
        assert!(!location.split('#').next().unwrap().contains("session"));
        headers.insert("x-real-ip", "198.51.100.10".parse().unwrap());
        assert_eq!(
            launch(state, peer, headers, Bytes::from(encode_params(&f)), "set".into(), uri)
                .await
                .status(),
            403
        );
    }
}
