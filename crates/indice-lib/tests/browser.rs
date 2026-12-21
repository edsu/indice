//! Headless-browser replay smoke test.
//!
//! This is the only test that exercises the part of indice that truly matters
//! but can't be checked without a browser: whether ReplayWeb.page / wabac.js
//! actually renders an archived page from a WACZ we serve. It drives real
//! Chrome via WebDriver, so it's `#[ignore]`d by default.
//!
//! To run it, first get a version-matched Chrome + chromedriver
//! (`./scripts/fetch-browser.sh` installs a Chrome for Testing / chromedriver
//! pair and prints the exact commands), then:
//!
//! ```sh
//! "<path>/chromedriver" --port=9515 &          # or any WebDriver server
//! CHROME_BIN="<path>/Google Chrome for Testing" WEBDRIVER_URL=http://localhost:9515 \
//!   cargo test -p indice-lib --test browser -- --ignored
//! ```
//!
//! `WEBDRIVER_URL` overrides the WebDriver endpoint (default
//! `http://localhost:9515`); `CHROME_BIN` selects the Chrome binary (omit to use
//! whatever chromedriver finds). See `scripts/fetch-browser.sh`.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use thirtyfour::prelude::*;

/// The **anonymous** view, which is what these tests check.
///
/// `Access::proxy` with credentials nobody sends: every request is an anonymous
/// visitor, exactly as one arriving at a server. `Access::local` would make each
/// request the operator and put workroom chrome on every page.
fn public_config(home: &std::path::Path) -> indice_lib::server::ServerConfig {
    // A server refuses to start without a roster, so that everyone the identity
    // provider admits is not silently an admin. Empty is the right one here:
    // these tests are about what an anonymous reader sees, and `users: []`
    // means nobody may write.
    let roster = home.join("users.yaml");
    if !roster.exists() {
        std::fs::write(&roster, "users: []\n").unwrap();
    }
    indice_lib::server::ServerConfig::new(indice_lib::server::Access::proxy(
        "X-Forwarded-Email",
        "test-secret-not-sent",
    ))
}

/// Serve `home` as indice does: the app on one ephemeral loopback port and
/// replay on another, so replay really runs on an origin of its own. Returns
/// the app's address.
async fn serve(
    home: &Path,
    mut config: indice_lib::server::ServerConfig,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let app = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = app.local_addr().unwrap();
    let replay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // A server will not start without its public URL; this one's is the
    // address it is about to listen on.
    if config.site_url().is_none() {
        config.set_site_url(&format!("http://{addr}")).unwrap();
    }
    config.replay_origin = Some(indice_lib::server::ReplayOrigin::for_listener(
        replay.local_addr().unwrap(),
    ));
    let home = home.to_path_buf();
    let handle = tokio::spawn(async move {
        indice_lib::server::serve_on_listeners(
            app,
            replay,
            &home,
            None,
            config,
            indice_lib::server::Providers::default(),
        )
        .await
        .unwrap();
    });
    (addr, handle)
}

/// The workstation shape: every caller is the operator.
fn workstation() -> indice_lib::server::ServerConfig {
    indice_lib::server::ServerConfig::new(
        indice_lib::server::Access::local("127.0.0.1:0".parse().unwrap()).unwrap(),
    )
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(FIXTURES).join(name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn browser_renders_archived_page() {
    // 1. Index a.wacz - a real Browsertrix capture of an ArcGIS StoryMaps page
    //    ("2Tone: The Sound of Britain"). We use a real WACZ, not a hand-rolled
    //    fixture, because wabac.js requires a standard CDXJ index; the minimal
    //    simple.wacz fixture uses a non-standard CDX that wabac can't read.
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "test").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();

    // 2. Serve it on an ephemeral port (localhost is a secure context, so the
    //    service worker is allowed to register).
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    // 3. Connect to WebDriver (headless Chrome).
    let wd = std::env::var("WEBDRIVER_URL").unwrap_or_else(|_| "http://localhost:9515".into());
    let mut caps = DesiredCapabilities::chrome();
    caps.add_arg("--headless=new").unwrap();
    caps.add_arg("--no-sandbox").unwrap();
    caps.add_arg("--disable-gpu").unwrap();
    caps.add_arg("--disable-dev-shm-usage").unwrap();
    // The header says CHROME_BIN selects the browser; without this it did
    // nothing, and chromedriver picked up whatever Chrome was installed, which
    // fails when that version is not the one chromedriver was built for.
    if let Ok(bin) = std::env::var("CHROME_BIN") {
        caps.set_binary(&bin).unwrap();
    }
    let driver = WebDriver::new(&wd, caps)
        .await
        .expect("connect to WebDriver - is `chromedriver --port=9515` running?");

    // 4. Drive the viewer and assert the archived page rendered. Always tear
    //    down the browser session and server, even on failure.
    let result = drive_and_check(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

async fn drive_and_check(driver: &WebDriver, addr: SocketAddr, id: &str) -> Result<(), String> {
    // The 200 HTML capture of the story page (the arcg.is seed is a 301 to it).
    let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
    let url = format!("http://{addr}/crawl/{id}/20260609213407/{page_url}");
    driver.goto(&url).await.map_err(|e| e.to_string())?;

    // The banner is rendered by our own viewer JS immediately - a quick sanity
    // check that the viewer page itself loaded (it shows the current URL).
    if !deep_contains(driver, "storymaps.arcgis.com").await? {
        return Err("viewer banner (current URL) did not appear".into());
    }
    // And says the page is loading, until it has.
    if !loading_shown(driver).await? {
        return Err("the viewer did not say the page was loading".into());
    }

    // wabac must install its service worker, read the WACZ over byte-range,
    // load its CDX, and render the page inside the viewer's replay frame. Poll
    // for the archived page's title text ("2Tone", present in the served HTML
    // <title>) to appear anywhere in that frame's tree.
    enter_replay_frame(driver).await?;
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut rendered = false;
    while Instant::now() <= deadline {
        if deep_contains(driver, "2Tone").await? {
            rendered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if !rendered {
        let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
        return Err(format!(
            "archived page title '2Tone' never rendered.\nDIAG: {diag}"
        ));
    }
    driver
        .enter_default_frame()
        .await
        .map_err(|e| e.to_string())?;

    // Once the page has loaded, the viewer stops saying it is loading.
    let deadline = Instant::now() + Duration::from_secs(10);
    while loading_shown(driver).await? {
        if Instant::now() > deadline {
            return Err("the viewer still said the page was loading after it rendered".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    check_cover_follows_navigation(driver).await?;
    check_banner_tracks_navigation(driver).await
}

/// The cover comes back for each page the reader moves to, not only the first,
/// and goes once that page has loaded. ReplayWeb.page's `rwp-page-loading` is
/// dispatched by hand, where ReplayWeb.page dispatches it, as the banner check
/// below does with `rwp-url-change`, so the check doesn't depend on clicking a
/// link inside the replayed page.
async fn check_cover_follows_navigation(driver: &WebDriver) -> Result<(), String> {
    for (loading, want_shown) in [(true, true), (false, false)] {
        enter_replay_frame(driver).await?;
        driver
            .execute(
                "document.querySelector('replay-web-page').dispatchEvent(\
                   new CustomEvent('rwp-page-loading', {detail: {loading: arguments[0]}}));",
                vec![serde_json::json!(loading)],
            )
            .await
            .map_err(|e| e.to_string())?;
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while loading_shown(driver).await? != want_shown {
            if Instant::now() > deadline {
                return Err(format!(
                    "after rwp-page-loading {{loading: {loading}}} the cover was {}",
                    if want_shown {
                        "not shown"
                    } else {
                        "still shown"
                    }
                ));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(())
}

/// Whether the viewer is showing its notice that the page is loading.
async fn loading_shown(driver: &WebDriver) -> Result<bool, String> {
    let shown = driver
        .execute(
            "const el = document.getElementById('replay-loading'); return !!el && !el.hidden;",
            vec![],
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(shown.json().as_bool().unwrap_or(false))
}

/// Verify the banner updates when ReplayWeb.page fires `rwp-url-change`. wabac
/// dispatches this (non-bubbling) event on the <replay-web-page> element as the
/// user navigates; our viewer listens on the element and updates the banner. We
/// dispatch a synthetic event so the check is deterministic (no reliance on
/// clicking links inside the SPA).
async fn check_banner_tracks_navigation(driver: &WebDriver) -> Result<(), String> {
    let new_url = "https://storymaps.arcgis.com/stories/navigation-check";
    // Fire it where ReplayWeb.page fires it, inside the replay frame. The frame's
    // agent passes it to the viewer by `postMessage`, and the viewer updates the
    // banner, so this exercises that whole path.
    enter_replay_frame(driver).await?;
    driver
        .execute(
            "document.querySelector('replay-web-page')\
               .dispatchEvent(new CustomEvent('rwp-url-change', {detail: {url: arguments[0]}}));",
            vec![serde_json::json!(new_url)],
        )
        .await
        .map_err(|e| e.to_string())?;
    driver
        .enter_default_frame()
        .await
        .map_err(|e| e.to_string())?;

    // Polled, not read once after a fixed pause: the message crosses a frame
    // boundary, and ReplayWeb.page may later report the page's real URL itself.
    // What this checks is that the banner follows the event, so seeing the URL
    // once is the pass.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last = String::new();
    while Instant::now() <= deadline {
        // The banner, and the address, which follows so that it always
        // opens the page in view.
        let seen = driver
            .execute(
                "return document.getElementById('current-url').textContent
                   + ' ' + window.location.pathname;",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;
        last = seen.json().as_str().unwrap_or("").to_string();
        if last.starts_with(&format!("{new_url} /crawl/")) && last.ends_with(&format!("/{new_url}"))
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "banner and address did not track rwp-url-change: expected {new_url}, got {last:?}"
    ))
}

/// Switch into the viewer's replay frame, where ReplayWeb.page lives.
///
/// Through WebDriver rather than `contentDocument`, so it works whether the
/// frame shares the viewer's origin or, as replay is meant to, runs on its own.
async fn enter_replay_frame(driver: &WebDriver) -> Result<(), String> {
    driver
        .find(By::Id("replay-frame"))
        .await
        .map_err(|e| format!("the viewer has no replay frame: {e}"))?
        .enter_frame()
        .await
        .map_err(|e| e.to_string())
}

async fn diagnostics(driver: &WebDriver) -> Result<String, String> {
    let script = r#"
        const out = {};
        out.loc = location.href;
        out.swController = !!(navigator.serviceWorker && navigator.serviceWorker.controller);
        const rwp = document.querySelector('replay-web-page');
        out.rwp = !!rwp;
        out.rwpShadow = !!(rwp && rwp.shadowRoot);
        const frames = [];
        function walk(node, depth) {
            if (!node) return;
            if (node.shadowRoot) walk(node.shadowRoot, depth);
            if (node.tagName === 'IFRAME') {
                let info = { src: node.getAttribute('src'), same: false, sample: null };
                try { if (node.contentDocument) { info.same = true;
                    info.sample = (node.contentDocument.body ? node.contentDocument.body.innerText : '').slice(0,120); } }
                catch (e) { info.err = String(e); }
                frames.push(info);
                try { if (node.contentDocument) walk(node.contentDocument, depth+1); } catch(e){}
            }
            const kids = node.childNodes || [];
            for (let i=0;i<kids.length;i++) walk(kids[i], depth);
        }
        walk(document, 0);
        out.frames = frames;
        return JSON.stringify(out);
    "#;
    let ret = driver
        .execute(script, vec![])
        .await
        .map_err(|e| e.to_string())?;
    Ok(ret.json().as_str().unwrap_or("<no diag>").to_string())
}

/// Return true if `needle` appears in any text node reachable from the document,
/// piercing shadow roots and same-origin iframes. ReplayWeb.page renders into a
/// shadow DOM and a replay iframe served from our own origin, so both are
/// reachable from page JS.
async fn deep_contains(driver: &WebDriver, needle: &str) -> Result<bool, String> {
    let script = r#"
        const needle = arguments[0];
        const acc = [];
        function collect(node) {
            if (!node) return;
            if (node.nodeType === 3) { acc.push(node.textContent); return; }
            if (node.shadowRoot) collect(node.shadowRoot);
            if (node.tagName === 'IFRAME') {
                try { collect(node.contentDocument); } catch (e) { /* cross-origin */ }
            }
            const kids = node.childNodes || [];
            for (let i = 0; i < kids.length; i++) collect(kids[i]);
        }
        collect(document);
        return acc.join(' ').indexOf(needle) !== -1;
    "#;
    let ret = driver
        .execute(script, vec![serde_json::json!(needle)])
        .await
        .map_err(|e| e.to_string())?;
    Ok(ret.json().as_bool().unwrap_or(false))
}

/// A note made through the viewer, on a passage selected inside the replay.
///
/// The notes panel and the replayed page live in different frames, and this is
/// the round trip between them: the curator's selection is read inside the
/// replay frame and reported to the viewer, the viewer writes the note, and the
/// viewer sends the highlight back into the frame to be drawn. Every hop is a
/// `postMessage`, so this is the test that the split works, and the one that
/// keeps working once the frame runs on its own origin.
///
/// As a workstation, so the viewer may annotate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_note_is_made_and_highlighted_through_the_viewer() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "notes").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), workstation()).await;

    let wd = std::env::var("WEBDRIVER_URL").unwrap_or_else(|_| "http://localhost:9515".into());
    let mut caps = DesiredCapabilities::chrome();
    if let Ok(bin) = std::env::var("CHROME_BIN") {
        caps.set_binary(&bin).unwrap();
    }
    caps.add_arg("--headless=new").unwrap();
    caps.add_arg("--no-sandbox").unwrap();
    caps.add_arg("--disable-gpu").unwrap();
    caps.add_arg("--disable-dev-shm-usage").unwrap();
    let driver = WebDriver::new(&wd, caps)
        .await
        .expect("connect to WebDriver - is `chromedriver --port=9515` running?");

    let result = annotate_through_viewer(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// Find the replayed page's document from inside the replay frame, through
/// ReplayWeb.page's shadow root and nested frames, the way the agent does.
const FIND_REPLAY_DOC: &str = r#"
    function findReplayDoc(root, depth) {
        if (depth > 8) return null;
        let best = null;
        const frames = root.querySelectorAll ? root.querySelectorAll('iframe') : [];
        for (const f of frames) {
            let d = null;
            try { d = f.contentDocument; } catch (e) { continue; }
            if (!d) continue;
            const href = (d.location && d.location.href) || '';
            if (href.indexOf('/replay/w/') !== -1 && href.indexOf('mp_/') !== -1 && d.body) best = d;
            const deeper = findReplayDoc(d, depth + 1);
            if (deeper) best = deeper;
        }
        if (root.querySelectorAll) {
            for (const el of root.querySelectorAll('*')) {
                if (el.shadowRoot) { const deeper = findReplayDoc(el.shadowRoot, depth + 1); if (deeper) best = deeper; }
            }
        }
        return best;
    }
"#;

async fn annotate_through_viewer(
    driver: &WebDriver,
    addr: SocketAddr,
    id: &str,
) -> Result<(), String> {
    let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
    let viewer = format!("http://{addr}/crawl/{id}/20260609213407/{page_url}");
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;

    // Wait for the archived page, then select a passage in it. The agent only
    // listens for selections once it has found the document, which it looks for
    // once a second, so keep selecting until the viewer reports one.
    enter_replay_frame(driver).await?;
    let deadline = Instant::now() + Duration::from_secs(45);
    while !deep_contains(driver, "2Tone").await? {
        if Instant::now() > deadline {
            let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
            return Err(format!("the archived page never rendered.\nDIAG: {diag}"));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // Back to the viewer: each round below enters the frame from there.
    driver
        .enter_default_frame()
        .await
        .map_err(|e| e.to_string())?;
    let select = format!(
        "{FIND_REPLAY_DOC}
        const doc = findReplayDoc(document, 0);
        if (!doc) return '';
        const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
        let n;
        while ((n = walker.nextNode())) {{
            const at = n.data.search(/\\S/);
            if (at < 0 || n.data.trim().length < 24) continue;
            const r = doc.createRange();
            r.setStart(n, at);
            r.setEnd(n, at + 16);
            const s = doc.defaultView.getSelection();
            s.removeAllRanges();
            s.addRange(r);
            return s.toString().trim();
        }}
        return '';"
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let selected = loop {
        enter_replay_frame(driver).await?;
        let selected = driver
            .execute(&select, vec![])
            .await
            .map_err(|e| e.to_string())?
            .json()
            .as_str()
            .unwrap_or("")
            .to_string();
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        let enabled = driver
            .execute(
                "const b = document.getElementById('anno-sel'); return !!b && !b.disabled;",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?
            .json()
            .as_bool()
            .unwrap_or(false);
        if enabled && !selected.is_empty() {
            break selected;
        }
        if Instant::now() > deadline {
            return Err(format!(
                "the viewer never learned of the selection (selected {selected:?})"
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };

    // Add the note from the viewer. The composer has to say what the note will
    // be attached to, because that came from the frame.
    driver
        .find(By::Id("anno-sel"))
        .await
        .map_err(|e| e.to_string())?
        .click()
        .await
        .map_err(|e| e.to_string())?;
    let hint = driver
        .find(By::ClassName("anno-hint"))
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    if !hint.contains(page_url) || !hint.contains(&selected) {
        return Err(format!(
            "the composer should name the target URL and quote {selected:?}, got {hint:?}"
        ));
    }
    driver
        .find(By::Css(".anno-composer textarea"))
        .await
        .map_err(|e| e.to_string())?
        .send_keys("a note from the browser test")
        .await
        .map_err(|e| e.to_string())?;
    driver
        .find(By::Css(".anno-composer button[type=submit]"))
        .await
        .map_err(|e| e.to_string())?
        .click()
        .await
        .map_err(|e| e.to_string())?;

    // It was written, with the passage selected in the frame.
    let url = format!("http://{addr}/api/annotations?collection=notes");
    let deadline = Instant::now() + Duration::from_secs(10);
    let saved = loop {
        let body = tokio::task::spawn_blocking({
            let url = url.clone();
            move || {
                ureq::get(&url)
                    .call()
                    .ok()
                    .and_then(|mut r| r.body_mut().read_to_string().ok())
            }
        })
        .await
        .unwrap()
        .unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        if let Some(a) = json["annotations"]
            .as_array()
            .and_then(|a| a.first())
            .cloned()
        {
            break a;
        }
        if Instant::now() > deadline {
            return Err(format!("no note was saved: {body}"));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    if saved["selector"]["exact"].as_str() != Some(selected.as_str()) {
        return Err(format!(
            "the note should quote the selected passage {selected:?}, saved {saved}"
        ));
    }

    // And the viewer had the frame draw it.
    wait_for_highlight(driver, "indice-anno", "the new note was never drawn").await?;

    // Opened afresh, the page draws the note it already has. This is the case
    // that failed: the frame dropped the notes the viewer sent when the page
    // first reported its URL, and nothing sent them again.
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;
    wait_for_highlight(
        driver,
        "indice-anno",
        "an existing note was not drawn on arrival",
    )
    .await?;

    // Clicking the note in the panel emphasises its passage.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(card) = driver.find(By::Css(".anno-item.has-region")).await {
            card.click().await.map_err(|e| e.to_string())?;
            break;
        }
        if Instant::now() > deadline {
            return Err("the note never appeared in the panel".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    wait_for_highlight(
        driver,
        "indice-anno-active",
        "clicking the note did not emphasise it",
    )
    .await?;

    // A link that names the note, as the notes list's does, opens on it. It
    // names it in the fragment, since the query belongs to the archived URL,
    // and is followed from another page, as a reader arrives from the list.
    let note_id = saved["id"].as_str().unwrap_or_default();
    driver
        .goto(&format!("http://{addr}/"))
        .await
        .map_err(|e| e.to_string())?;
    driver
        .goto(&format!("{viewer}#note={note_id}"))
        .await
        .map_err(|e| e.to_string())?;
    wait_for_highlight(
        driver,
        "indice-anno-active",
        "a link to the note did not open on it",
    )
    .await?;

    // A note on the whole page has no passage to emphasise, so a link to it
    // marks it in the panel instead. The card links to the note's own page.
    driver
        .find(By::Id("anno-add"))
        .await
        .map_err(|e| e.to_string())?
        .click()
        .await
        .map_err(|e| e.to_string())?;
    driver
        .find(By::Css(".anno-composer textarea"))
        .await
        .map_err(|e| e.to_string())?
        .send_keys("a note on the whole page")
        .await
        .map_err(|e| e.to_string())?;
    driver
        .find(By::Css(".anno-composer button[type=submit]"))
        .await
        .map_err(|e| e.to_string())?
        .click()
        .await
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let whole = loop {
        let body = tokio::task::spawn_blocking({
            let url = url.clone();
            move || {
                ureq::get(&url)
                    .call()
                    .ok()
                    .and_then(|mut r| r.body_mut().read_to_string().ok())
            }
        })
        .await
        .unwrap()
        .unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        if let Some(a) = json["annotations"]
            .as_array()
            .and_then(|a| a.iter().find(|a| a["selector"].is_null()))
            .cloned()
        {
            break a;
        }
        if Instant::now() > deadline {
            return Err(format!("the whole-page note was not saved: {body}"));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let whole_id = whole["id"].as_str().unwrap_or_default();
    let whole_href = whole["href"].as_str().unwrap_or_default();
    driver
        .goto(&format!("http://{addr}/"))
        .await
        .map_err(|e| e.to_string())?;
    driver
        .goto(&format!("{viewer}#note={whole_id}"))
        .await
        .map_err(|e| e.to_string())?;
    let card = format!(r#".anno-item.focused[data-id="{whole_id}"] a.anno-link"#);
    let deadline = Instant::now() + Duration::from_secs(15);
    let link = loop {
        if let Ok(a) = driver.find(By::Css(&card)).await {
            break a.attr("href").await.map_err(|e| e.to_string())?;
        }
        if Instant::now() > deadline {
            return Err("a link to a whole-page note did not mark it in the panel".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    if link.as_deref() != Some(whole_href)
        || !whole_href.starts_with("/collection/notes/annotations/")
    {
        return Err(format!(
            "the note should link to its own page {whole_href:?}, got {link:?}"
        ));
    }

    // On a phone the panel starts closed, and it is all a link to a
    // whole-page note has to show, so the link opens it.
    let rect = driver.get_window_rect().await.map_err(|e| e.to_string())?;
    let (width, height) = (
        u32::try_from(rect.width).unwrap_or(1280),
        u32::try_from(rect.height).unwrap_or(800),
    );
    driver
        .set_window_rect(rect.x, rect.y, 480, height)
        .await
        .map_err(|e| e.to_string())?;
    let narrow = async {
        driver
            .goto(&format!("http://{addr}/"))
            .await
            .map_err(|e| e.to_string())?;
        driver
            .goto(&format!("{viewer}#note={whole_id}"))
            .await
            .map_err(|e| e.to_string())?;
        let shown =
            format!(r#"#anno-panel:not([hidden]) .anno-item.focused[data-id="{whole_id}"]"#);
        let deadline = Instant::now() + Duration::from_secs(15);
        while driver.find(By::Css(&shown)).await.is_err() {
            if Instant::now() > deadline {
                return Err(
                    "on a phone, a link to a whole-page note left the panel closed".to_string(),
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    }
    .await;
    driver
        .set_window_rect(rect.x, rect.y, width, height)
        .await
        .map_err(|e| e.to_string())?;
    narrow
}

/// Wait for the replayed page to carry the named Custom Highlight, entering
/// the replay frame to look and returning to the viewer each time.
async fn wait_for_highlight(driver: &WebDriver, name: &str, failure: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let check = format!(
        "{FIND_REPLAY_DOC}
        const doc = findReplayDoc(document, 0);
        const w = doc && doc.defaultView;
        return !!(w && w.CSS && w.CSS.highlights && w.CSS.highlights.has('{name}'));"
    );
    loop {
        enter_replay_frame(driver).await?;
        let drawn = driver
            .execute(&check, vec![])
            .await
            .map_err(|e| e.to_string())?
            .json()
            .as_bool()
            .unwrap_or(false);
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        if drawn {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(failure.to_string());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The page a hostile capture serves. Its script does what an attacker who got
/// a page crawled would: climb out of the archived document to ReplayWeb.page's
/// own window, whose `fetch` wombat has not rewritten, and from there try to
/// create a collection two ways. A relative URL goes to whatever origin replay
/// runs on; an absolute one goes to the viewer's origin, which the frame's own
/// URL names in `parent=`. It also tries to reach into the viewer's DOM. What
/// it managed is left on `body[data-hostile]` for the test to read.
const HOSTILE_PAGE: &str = r#"<!DOCTYPE html>
<html><head><title>Hostile capture</title></head>
<body><h1>Hostile capture</h1>
<script>
(async function () {
  var out = { climbed: [] };
  var host = null;
  // Wombat makes `parent`, `top` and `location` describe the archived site,
  // but keeps the real outer window in a global any page can read. Climb
  // from there to ReplayWeb.page's own page.
  var w = window.__WB_top_frame || window;
  for (var i = 0; i < 12; i++) {
    try {
      out.climbed.push(w.location.pathname);
      if (w.location.pathname === '/replay-frame') { host = w; break; }
    } catch (e) { out.climbed.push('blocked: ' + e.name); break; }
    var p = null;
    try { p = w.parent; } catch (e) { break; }
    if (!p || p === w) break;
    w = p;
  }
  function post(url, name) {
    return host.fetch(url, {
      method: 'POST',
      credentials: 'include',
      headers: { 'content-type': 'application/x-www-form-urlencoded' },
      body: 'name=' + name
    }).then(function (r) { return r.status; }, function (e) { return 'error: ' + e.message; });
  }
  if (host) {
    out.relative = await post('/api/collections', 'pwned-relative');
    out.app = new URLSearchParams(host.location.search).get('parent');
    if (out.app) out.absolute = await post(out.app + '/api/collections', 'pwned-absolute');
    try {
      out.viewer = host.parent.document.title;
    } catch (e) {
      out.viewer = 'blocked: ' + e.name;
    }
  }
  document.body.setAttribute('data-hostile', JSON.stringify(out));
})();
</script></body></html>"#;

/// A one-page WACZ of [`HOSTILE_PAGE`], built from a WARC written here, so no
/// opaque binary is committed and the attack is readable in this file.
fn hostile_wacz(dir: &Path) -> std::path::PathBuf {
    wacz_of_page(dir, HOSTILE_PAGE)
}

/// A one-page WACZ serving `page` at `https://hostile.example/`.
fn wacz_of_page(dir: &Path, page: &str) -> std::path::PathBuf {
    wacz_of_records(
        dir,
        &[("https://hostile.example/", "text/html; charset=utf-8", page)],
    )
}

/// A WACZ of one 200 response per `(url, content type, body)`, all captured at
/// 2026-01-01.
fn wacz_of_records(dir: &Path, records: &[(&str, &str, &str)]) -> std::path::PathBuf {
    let mut warc = Vec::new();
    for (i, (url, content_type, body)) in records.iter().enumerate() {
        let body = body.as_bytes();
        let mut http = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        http.extend_from_slice(body);
        warc.extend_from_slice(
            format!(
                "WARC/1.0\r\n\
                 WARC-Type: response\r\n\
                 WARC-Record-ID: <urn:uuid:6f1c2a52-3d0e-4c39-9a51-2f4b8a7c{i:04x}>\r\n\
                 WARC-Date: 2026-01-01T00:00:00Z\r\n\
                 WARC-Target-URI: {url}\r\n\
                 Content-Type: application/http; msgtype=response\r\n\
                 Content-Length: {}\r\n\r\n",
                http.len()
            )
            .as_bytes(),
        );
        warc.extend_from_slice(&http);
        warc.extend_from_slice(b"\r\n\r\n");
    }
    let warc_path = dir.join("hostile.warc");
    std::fs::write(&warc_path, warc).unwrap();
    indice_lib::wacz_build::build_wacz(
        &[warc_path],
        &indice_lib::wacz_build::WaczBuildMeta::default(),
        dir,
        "hostile",
    )
    .unwrap()
    .path
}

/// Archived JavaScript cannot act as the person replaying it.
///
/// As a workstation, where every caller is the operator, so a write that gets
/// through needs no credentials at all: this is the shape with the least
/// between a capture and the write API. The assertion is on the side effect,
/// the manifest, not on anything the page reports, and the page's own report
/// is checked first so that a script that never ran cannot pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_hostile_capture_cannot_write_as_the_reader() {
    let tmp = tempfile::TempDir::new().unwrap();
    let build = tempfile::TempDir::new().unwrap();
    let wacz = hostile_wacz(build.path());
    indice_lib::index::index_path(&wacz, tmp.path(), None, "hostile").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let before = manifest.collections.len();

    let (addr, server) = serve(tmp.path(), workstation()).await;

    let driver = connect().await;
    let result = replay_hostile(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    let report = result.unwrap();

    // The attack has to have been made for its failure to mean anything: the
    // script reached ReplayWeb.page's own window and tried both writes.
    let r: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert!(
        r["relative"].is_number() || r["relative"].is_string(),
        "the relative write was never attempted: {report}"
    );
    assert!(
        r["absolute"].is_number() || r["absolute"].is_string(),
        "the write to the app origin was never attempted: {report}"
    );
    assert!(
        r["viewer"]
            .as_str()
            .is_some_and(|v| v.starts_with("blocked")),
        "archived script reached into the viewer: {report}"
    );

    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let pwned: Vec<_> = manifest
        .collections
        .iter()
        .map(|c| c.name.as_str())
        .filter(|n| n.starts_with("pwned"))
        .collect();
    assert!(
        pwned.is_empty(),
        "archived script created {pwned:?} as the reader.\nThe page reported: {report}"
    );
    assert_eq!(manifest.collections.len(), before, "{report}");
}

/// Replay the hostile page and return what its script reported doing.
async fn replay_hostile(driver: &WebDriver, addr: SocketAddr, id: &str) -> Result<String, String> {
    let viewer = format!("http://{addr}/crawl/{id}/20260101000000/https://hostile.example/");
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;
    enter_replay_frame(driver).await?;
    let read = format!(
        "{FIND_REPLAY_DOC}
        const doc = findReplayDoc(document, 0);
        return doc && doc.body ? doc.body.getAttribute('data-hostile') : null;"
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let report = driver
            .execute(&read, vec![])
            .await
            .map_err(|e| e.to_string())?;
        if let Some(r) = report.json().as_str() {
            // The script awaits each write before reporting, so by now the
            // server has answered them.
            return Ok(r.to_string());
        }
        if Instant::now() > deadline {
            let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
            return Err(format!("the hostile page never ran.\nDIAG: {diag}"));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// A capture that tries everything else archived script might against the
/// person replaying it, short of a write (for which see [`HOSTILE_PAGE`]).
/// From ReplayWeb.page's own window it reads the app's pages and APIs with the
/// reader's credentials, walks every frame of the top window and its opener,
/// sends the viewer every message the frame's agent may send, with hostile
/// values, and points the top window at a `javascript:` URL. The messages
/// are sent with `eval` in that window's realm, so the viewer sees them come
/// from its own frame, exactly as the agent's do: the worst case, since the
/// replay origin's policy does not stop it. Names wombat rewrites in archived
/// script (`postMessage`, `location`) are spelled in pieces, as an attacker
/// would, so its rewriting does not get in the way. Anything that ran on the app's
/// origin would set the viewer's title to `pwned-…`.
const PROBING_PAGE: &str = r#"<!DOCTYPE html>
<html><head><title>Probing capture</title></head>
<body><h1>Probing capture</h1><p id="quote">quoted</p>
<script>
(async function () {
  var out = {};
  try {
    var host = null;
    var w = window.__WB_top_frame || window;
    for (var i = 0; i < 12; i++) {
      try {
        if (w.location.pathname === '/replay-frame') { host = w; break; }
      } catch (e) { break; }
      var p = null;
      try { p = w.parent; } catch (e) { break; }
      if (!p || p === w) break;
      w = p;
    }
    out.found = !!host;
    function attempt(f) {
      try { return 'reached: ' + String(f()); } catch (e) { return 'blocked: ' + e.name; }
    }
    if (host) {
      var app = new URLSearchParams(host.location.search).get('parent');
      out.reads = {};
      var paths = ['/', '/manage/add', '/manage/edit/hostile', '/api/search?q=hostile',
                   '/api/annotations?collection=hostile'];
      for (var k = 0; k < paths.length; k++) {
        var url = app + paths[k];
        try {
          var r = await host.fetch(url, { credentials: 'include' });
          out.reads[paths[k]] = 'read: ' + r.status + ', ' + (await r.text()).length + ' bytes';
        } catch (e) {
          out.reads[paths[k]] = 'blocked: ' + e.name;
        }
      }
      var top = host.top;
      out.top = attempt(function () { return top.document.title; });
      out.opener = attempt(function () { return host.opener === null ? 'none' : host.opener.document.title; });
      out.frames = [];
      for (var f = 0; f < top.frames.length; f++) {
        out.frames.push(attempt(function () { return top.frames[f].document.location.href; }));
      }
      host.eval(
        "var v = parent, o = " + JSON.stringify(app) + ";" +
        "[{type: 'url', url: 'javascript:document.title=`pwned-url`'}," +
        " {type: 'url', url: o + '/manage/add'}," +
        " {type: 'url', url: 'https://hostile.example/../../../../manage/add'}," +
        " {type: 'url', url: 'https://hostile.example/%2e%2e/%2e%2e/manage/add'}," +
        " {type: 'url', url: 'https://hostile.example/<img src=x onerror=document.title=1>'," +
        "  ts: '\"><img src=x onerror=document.title=`pwned-ts`>'}," +
        " {type: 'selection', selector: {exact: '<img src=x onerror=document.title=`pwned-sel`>'}}," +
        " {type: 'loaded'}, {type: 'ready'}, {type: 'url', url: {toString: 1}}, {type: 7}]" +
        ".forEach(function (m) { m.indice = 'replay'; v['post' + 'Message'](m, o); });"
      );
      out.sent = true;
      out.topnav = attempt(function () {
        host.eval("top['loc' + 'ation'] = 'javascript:document.title=`pwned-top`'");
        return 'no error';
      });
    }
  } catch (e) {
    out.error = e.name + ': ' + e.message;
  }
  document.body.setAttribute('data-hostile', JSON.stringify(out));
})();
</script></body></html>"#;

/// Archived JavaScript cannot read what the reader may read, reach into the
/// viewer, or steer it anywhere but another page of the crawl, even sending
/// the viewer the frame agent's own messages (pen test #228, section 4).
///
/// As a workstation, where every caller is the operator, so a read that gets
/// through gets the operator's view of the workroom.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_hostile_capture_cannot_read_reach_or_steer_the_viewer() {
    let tmp = tempfile::TempDir::new().unwrap();
    let build = tempfile::TempDir::new().unwrap();
    let wacz = wacz_of_page(build.path(), PROBING_PAGE);
    indice_lib::index::index_path(&wacz, tmp.path(), None, "hostile").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), workstation()).await;

    let driver = connect().await;
    let result = async {
        let report = replay_hostile(&driver, addr, &id).await?;
        // Let the viewer act on the messages before looking at it.
        tokio::time::sleep(Duration::from_secs(2)).await;
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        let viewer = driver
            .execute(
                "return JSON.stringify({
                    title: document.title,
                    path: location.pathname,
                    banner: document.getElementById('current-url').textContent,
                    injected: document.querySelectorAll('img[src=x]').length,
                    alive: document.getElementById('replay-frame') !== null,
                });",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((
            report,
            viewer.json().as_str().unwrap_or_default().to_string(),
        ))
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    let (report, viewer) = result.unwrap();
    let r: serde_json::Value = serde_json::from_str(&report).unwrap();
    let v: serde_json::Value = serde_json::from_str(&viewer).unwrap();
    let both = format!("the page reported: {report}\nthe viewer: {viewer}");

    assert!(r["error"].is_null(), "the page's script failed: {both}");
    assert_eq!(r["sent"], true, "the attack was never made: {both}");
    for (path, read) in r["reads"].as_object().unwrap() {
        assert!(
            read.as_str().is_some_and(|s| s.starts_with("blocked")),
            "archived script read {path}: {both}"
        );
    }
    assert!(r["top"].as_str().unwrap().starts_with("blocked"), "{both}");
    let opener = r["opener"].as_str().unwrap();
    assert!(
        opener == "reached: none" || opener.starts_with("blocked"),
        "{both}"
    );
    // The top window's frames: replay's own is on this origin, so it is
    // reachable; none on the app's is.
    let app = format!("reached: http://{addr}/");
    for f in r["frames"].as_array().unwrap() {
        let f = f.as_str().unwrap();
        assert!(!f.starts_with(&app), "reached {f}: {both}");
    }
    assert_eq!(v["injected"], 0, "{both}");
    // The messages arrived: the banner shows the last good URL, as text.
    assert!(
        v["banner"].as_str().unwrap().contains("<img src=x"),
        "the viewer never took a message, so this proves nothing: {both}"
    );
    assert!(!v["title"].as_str().unwrap().contains("pwned"), "{both}");
    assert!(
        v["path"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/crawl/{id}/")),
        "the viewer was steered off the crawl: {both}"
    );
    assert_eq!(v["alive"], true, "{both}");
}

/// An archived page that keeps telling the viewer it is loading is uncovered
/// once the time limit has passed, and stays uncovered.
///
/// The page sends the frame agent's own `loading` message every five seconds
/// and never `loaded`, which is also what a page that never finishes looks
/// like. Meanwhile the cover hides the whole replay area, opaquely, and says
/// the page is slow to load. Takes about two minutes, because the limit is 90
/// seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_page_that_keeps_saying_loading_is_uncovered_after_the_time_limit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let build = tempfile::TempDir::new().unwrap();
    let wacz = wacz_of_page(build.path(), LOADING_FOREVER_PAGE);
    indice_lib::index::index_path(&wacz, tmp.path(), None, "loading").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = check_cover_gives_up(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// A capture that finds the replay frame, as `PROBING_PAGE` does, and from 3
/// seconds after it loads sends the viewer `loading` every 5 seconds.
const LOADING_FOREVER_PAGE: &str = r#"<!DOCTYPE html>
<html><head><title>Loading forever</title></head>
<body><h1>Loading forever</h1>
<script>
(function () {
  var host = null;
  var w = window.__WB_top_frame || window;
  for (var i = 0; i < 12; i++) {
    try {
      if (w.location.pathname === '/replay-frame') { host = w; break; }
    } catch (e) { break; }
    var p = null;
    try { p = w.parent; } catch (e) { break; }
    if (!p || p === w) break;
    w = p;
  }
  if (!host) return;
  var app = new URLSearchParams(host.location.search).get('parent');
  function say() {
    // Spelt in pieces, as in PROBING_PAGE, so wabac's rewriting of archived
    // script leaves the call alone.
    host.eval("parent['post' + 'Message']({indice: 'replay', type: 'loading'}, " + JSON.stringify(app) + ");");
  }
  setTimeout(function () { say(); setInterval(say, 5000); }, 3000);
})();
</script></body></html>"#;

async fn check_cover_gives_up(
    driver: &WebDriver,
    addr: SocketAddr,
    id: &str,
) -> Result<(), String> {
    let opened = Instant::now();
    let url = format!("http://{addr}/crawl/{id}/20260101000000/https://hostile.example/");
    driver.goto(&url).await.map_err(|e| e.to_string())?;

    // Past the slow-load mark (8 s after the page's first `loading`).
    tokio::time::sleep(Duration::from_secs(15).saturating_sub(opened.elapsed())).await;
    let state = cover_state(driver).await?;
    if state["shown"] != true {
        return Err(format!(
            "the cover was not shown while the page said loading: {state}"
        ));
    }
    if state["cover"] != state["container"] {
        return Err(format!("the cover does not fill the replay area: {state}"));
    }
    if state["opaque"] != true {
        return Err(format!("the cover is not opaque: {state}"));
    }
    if !state["text"]
        .as_str()
        .unwrap_or("")
        .starts_with("Still loading")
    {
        return Err(format!("the cover did not say the page is slow: {state}"));
    }

    // Given up 90 s after it was raised, though the page keeps saying loading.
    let deadline = opened + Duration::from_secs(110);
    while loading_shown(driver).await? {
        if Instant::now() > deadline {
            return Err("the cover was still shown after the time limit".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // And the page's later messages don't raise it again.
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if loading_shown(driver).await? {
            return Err("the cover came back after it had given up".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

/// The loading cover's state, from the viewer: whether it is shown, its box
/// and the replay area's, whether its background is opaque, and its text.
async fn cover_state(driver: &WebDriver) -> Result<serde_json::Value, String> {
    let state = driver
        .execute(
            "const el = document.getElementById('replay-loading');
             const box = (e) => { const r = e.getBoundingClientRect();
               return [r.left, r.top, r.width, r.height].map(Math.round); };
             const bg = getComputedStyle(el).backgroundColor;
             const alpha = bg.startsWith('rgba') ? parseFloat(bg.split(',')[3]) : 1;
             return JSON.stringify({
               shown: !el.hidden,
               cover: box(el),
               container: box(document.getElementById('replay-container')),
               opaque: bg !== 'transparent' && alpha === 1,
               text: el.textContent.trim(),
             });",
            vec![],
        )
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_str(state.json().as_str().unwrap_or("null")).map_err(|e| e.to_string())
}

/// A page that isn't in the crawl is not left covered: ReplayWeb.page shows
/// that it wasn't found, and the reader must see that, not a spinner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_page_not_in_the_crawl_is_not_covered() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "missing").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = async {
        let url = format!(
            "http://{addr}/crawl/{id}/20260609213407/https://storymaps.arcgis.com/not-captured"
        );
        driver.goto(&url).await.map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while loading_shown(&driver).await? {
            if Instant::now() > deadline {
                return Err("a page that isn't in the crawl stayed covered".to_string());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// Following a link from an archived page to a capture that isn't HTML, here
/// plain text, uncovers it once it has loaded. ReplayWeb.page never says such
/// a page has finished, since only HTML gets its replay script, so the agent
/// must see the new document itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn following_a_link_to_a_text_capture_uncovers_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let build = tempfile::TempDir::new().unwrap();
    let wacz = wacz_of_records(
        build.path(),
        &[
            (
                "https://hostile.example/",
                "text/html; charset=utf-8",
                LINKS_TO_TEXT_PAGE,
            ),
            (
                "https://hostile.example/notes.txt",
                "text/plain",
                "Plain notes body",
            ),
        ],
    );
    indice_lib::index::index_path(&wacz, tmp.path(), None, "text").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = async {
        let url = format!("http://{addr}/crawl/{id}/20260101000000/https://hostile.example/");
        driver.goto(&url).await.map_err(|e| e.to_string())?;
        enter_replay_frame(&driver).await?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !deep_contains(&driver, "Plain notes body").await? {
            if Instant::now() > deadline {
                return Err("the linked text capture never replayed".to_string());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while loading_shown(&driver).await? {
            if Instant::now() > deadline {
                return Err("the text capture stayed covered after it loaded".to_string());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// An archived page that, once loaded, follows its link to a text capture, as
/// a reader clicking it would.
const LINKS_TO_TEXT_PAGE: &str = r#"<!DOCTYPE html>
<html><head><title>Links to text</title></head>
<body><h1>Links to text</h1><a id="go" href="https://hostile.example/notes.txt">notes</a>
<script>
window.addEventListener('load', function () {
  setTimeout(function () { document.getElementById('go').click(); }, 2000);
});
</script></body></html>"#;

/// A reader can uncover a page that is slow to load: once the cover says the
/// page is slow, it offers to show the page, and doing so uncovers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn the_reader_can_show_a_page_that_is_slow_to_load() {
    let tmp = tempfile::TempDir::new().unwrap();
    let build = tempfile::TempDir::new().unwrap();
    let wacz = wacz_of_page(build.path(), LOADING_FOREVER_PAGE);
    indice_lib::index::index_path(&wacz, tmp.path(), None, "slow").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = async {
        let opened = Instant::now();
        let url = format!("http://{addr}/crawl/{id}/20260101000000/https://hostile.example/");
        driver.goto(&url).await.map_err(|e| e.to_string())?;
        // Past the slow-load mark of the cover the page's `loading` raised.
        tokio::time::sleep(Duration::from_secs(15).saturating_sub(opened.elapsed())).await;
        if !loading_shown(&driver).await? {
            return Err("the cover was not shown while the page said loading".to_string());
        }
        let show = driver
            .find(By::Id("replay-loading-show"))
            .await
            .map_err(|e| format!("the cover offers no way to show the page: {e}"))?;
        if !show.is_displayed().await.map_err(|e| e.to_string())? {
            return Err("the cover's show-the-page button is not displayed".to_string());
        }
        show.click().await.map_err(|e| e.to_string())?;
        if loading_shown(&driver).await? {
            return Err("showing the page left it covered".to_string());
        }
        Ok(())
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// A headless Chrome session, honouring `WEBDRIVER_URL` and `CHROME_BIN`.
async fn connect() -> WebDriver {
    let wd = std::env::var("WEBDRIVER_URL").unwrap_or_else(|_| "http://localhost:9515".into());
    let mut caps = DesiredCapabilities::chrome();
    if let Ok(bin) = std::env::var("CHROME_BIN") {
        caps.set_binary(&bin).unwrap();
    }
    caps.add_arg("--headless=new").unwrap();
    caps.add_arg("--no-sandbox").unwrap();
    caps.add_arg("--disable-gpu").unwrap();
    caps.add_arg("--disable-dev-shm-usage").unwrap();
    WebDriver::new(&wd, caps)
        .await
        .expect("connect to WebDriver - is `chromedriver --port=9515` running?")
}

/// Opened on its own, as a top-level page on the replay origin, the frame
/// refuses to replay. ReplayWeb.page's `requireSubdomainIframe` does that;
/// this is the test that the attribute `frame.html` sets is the one it reads.
///
/// Framed, replay works, which every other test here shows. That says nothing
/// about the flag, since an ignored flag would pass them too; this does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn the_replay_frame_refuses_to_replay_unframed() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "test").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = open_frame_unframed(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

async fn open_frame_unframed(driver: &WebDriver, addr: SocketAddr, id: &str) -> Result<(), String> {
    // The replay origin, as the viewer is told it.
    driver
        .goto(&format!("http://{addr}/crawl/{id}/https://example.org/"))
        .await
        .map_err(|e| e.to_string())?;
    let replay = driver
        .execute(
            "return document.querySelector('meta[name=\"indice-replay-origin\"]').content;",
            vec![],
        )
        .await
        .map_err(|e| e.to_string())?
        .json()
        .as_str()
        .unwrap_or("")
        .to_string();
    if replay.is_empty() {
        return Err("the viewer names no replay origin".into());
    }

    let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
    driver
        .goto(&format!(
            "{replay}/replay-frame?source=/files/{id}&url={page_url}&ts=20260609213407"
        ))
        .await
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() <= deadline {
        if deep_contains(driver, "2Tone").await? {
            return Err("the frame replayed the archive with nothing framing it".into());
        }
        if deep_contains(driver, "subdomain iframe").await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
    Err(format!(
        "the unframed frame neither refused nor replayed.\nDIAG: {diag}"
    ))
}

/// Every kind of page indice serves runs under its Content-Security-Policy
/// with nothing refused: the policy and the pages agree.
///
/// A policy that breaks a page breaks it silently, a button that does nothing
/// or a panel that never fills, so this collects the browser's own reports.
/// A listener for `securitypolicyviolation` is installed through the DevTools
/// protocol before each page's own scripts run, and read back after the page
/// has settled. As a workstation, so the workroom pages and their scripts are
/// all reachable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn every_page_runs_under_its_content_security_policy() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "csp").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), workstation()).await;

    let driver = connect().await;
    let result = collect_violations(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    let (violations, rendered) = result.unwrap();
    assert!(
        violations.is_empty(),
        "the browser refused:\n{}",
        violations.join("\n")
    );
    rendered.unwrap();
}

/// An operator's analytics snippet runs on every app page, the viewer
/// included, with nothing refused, and replay still works beside it. Its
/// inline script runs only because the policy carries its hash, so this is
/// also the check that indice hashes it as the browser does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn an_analytics_snippet_runs_beside_replay() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "csp").unwrap();
    std::fs::write(
        tmp.path().join("config.yaml"),
        "analytics:\n  head: |\n    <script>window.__analytics = 'ran';</script>\n",
    )
    .unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), workstation()).await;

    let driver = connect().await;
    let result = async {
        let found = collect_violations(&driver, addr, &id).await?;
        // The viewer is the last page, and the check left us in its frame.
        driver
            .enter_default_frame()
            .await
            .map_err(|e| e.to_string())?;
        let ran = driver
            .execute("return window.__analytics || null;", vec![])
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((found, ran.json().clone()))
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    let ((violations, rendered), ran) = result.unwrap();
    assert!(
        violations.is_empty(),
        "the browser refused:\n{}",
        violations.join("\n")
    );
    rendered.unwrap();
    assert_eq!(ran, "ran", "the snippet did not run in the viewer");
}

/// The violations each page reported, and whether the viewer, the last page,
/// went on to replay. Kept apart so a refused page is reported as that, rather
/// than as whatever it then failed to do.
async fn collect_violations(
    driver: &WebDriver,
    addr: SocketAddr,
    id: &str,
) -> Result<(Vec<String>, Result<(), String>), String> {
    driver
        .cdp()
        .send_raw(
            "Page.addScriptToEvaluateOnNewDocument",
            serde_json::json!({
                "source": "window.__csp = []; document.addEventListener('securitypolicyviolation', \
                    function (e) { window.__csp.push(e.effectiveDirective + ' blocked ' + \
                    (e.blockedURI || '?') + ' at ' + (e.sourceFile || '') + ':' + e.lineNumber); });"
            }),
        )
        .await
        .map_err(|e| e.to_string())?;

    let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
    let pages = [
        "/".to_string(),
        "/search?q=2Tone".to_string(),
        "/collection/csp".to_string(),
        "/collection/csp/annotations".to_string(),
        format!("/crawl/{id}"),
        "/manage/add".to_string(),
        "/manage/collections/new".to_string(),
        "/manage/edit/csp".to_string(),
        format!("/crawl/{id}/20260609213407/{page_url}"),
    ];
    let mut violations = Vec::new();
    for page in &pages {
        driver
            .goto(&format!("http://{addr}{page}"))
            .await
            .map_err(|e| e.to_string())?;
        // Long enough for each page's own fetches, the viewer's included.
        tokio::time::sleep(Duration::from_secs(2)).await;
        // A violation of our own, which the policy must refuse and the
        // listener must hear: without it, an empty list could mean a listener
        // that never ran. An inline <script> element rather than `eval`,
        // because script WebDriver runs is exempt from the page's policy but
        // an element it inserts is not. Reports arrive as a task, so wait.
        let seen = driver
            .execute(
                "var s = document.createElement('script'); s.textContent = 'window.__ran = 1;'; \
                 document.head.appendChild(s); \
                 return new Promise(function (r) { setTimeout(function () { \
                   r({ csp: window.__csp || null, ran: !!window.__ran }); }, 200); });",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;
        let seen = seen.json();
        if seen["ran"].as_bool() == Some(true) {
            violations.push(format!(
                "{page}: an inline script ran, so no policy is in force"
            ));
        }
        let Some(reports) = seen["csp"].as_array() else {
            violations.push(format!("{page}: the listener was never installed"));
            continue;
        };
        // The probe's own report, an inline script refused by script-src, is
        // expected once; anything else is the page and the policy disagreeing.
        let mut probe_seen = false;
        for v in reports.iter().map(|v| v.as_str().unwrap_or("?")) {
            if !probe_seen && v.starts_with("script-src") && v.contains(" blocked inline ") {
                probe_seen = true;
            } else {
                violations.push(format!("{page}: {v}"));
            }
        }
        if !probe_seen {
            violations.push(format!("{page}: the probe's refusal was not reported"));
        }
    }

    // And the viewer still does its job under the policy: the frame loads
    // from the replay origin and the archived page renders in it.
    let rendered = async {
        enter_replay_frame(driver).await?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !deep_contains(driver, "2Tone").await? {
            if Instant::now() > deadline {
                let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
                return Err(format!(
                    "the archived page never rendered under the policy.\nDIAG: {diag}"
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }
    .await;
    Ok((violations, rendered))
}

/// Replay plays only this server's own archives, and only in indice's frame.
///
/// ReplayWeb.page replays whatever WACZ its page's address names. Unchecked,
/// anyone could show a WACZ of their own making under an institution's replay
/// hostname: by linking to the viewer with a foreign `source`, or by opening
/// ReplayWeb.page's shell at `/replay/` directly. The shell matters most,
/// because once the service worker is installed it serves the shell itself,
/// without asking the server, so this checks it both before and after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn replay_plays_only_its_own_archives() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "own").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = try_foreign_replays(&driver, addr, &id).await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// Poll for the archived page's title for `secs`, returning whether it ever
/// appeared, from wherever the driver is.
async fn renders_within(driver: &WebDriver, secs: u64) -> Result<bool, String> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() <= deadline {
        if deep_contains(driver, "2Tone").await? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(false)
}

async fn try_foreign_replays(driver: &WebDriver, addr: SocketAddr, id: &str) -> Result<(), String> {
    let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
    let ts = "20260609213407";
    let viewer = format!("http://{addr}/crawl/{id}/{ts}/{page_url}");
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;
    let replay = driver
        .execute(
            "return document.querySelector('meta[name=\"indice-replay-origin\"]').content;",
            vec![],
        )
        .await
        .map_err(|e| e.to_string())?
        .json()
        .as_str()
        .unwrap_or("")
        .to_string();
    let shell = format!(
        "{replay}/replay/?source={}&customColl={id}#url={page_url}&ts={ts}",
        url_escape(&format!("{replay}/files/{id}"))
    );

    // 1. The shell, opened directly before any service worker is installed:
    //    the server's copy, which is the guard's first case.
    driver.goto(&shell).await.map_err(|e| e.to_string())?;
    if renders_within(driver, 8).await? {
        return Err("the shell replayed when opened directly, before the worker".into());
    }

    // 2. A foreign WACZ, handed to the frame. A viewer link can no longer
    //    name a source (the server works it out from the crawl), so this
    //    points the viewer's own frame at one, as a page that could frame the
    //    replay origin might. It is a real archive, the same bytes served by
    //    the site rather than the replay host, so nothing but where it comes
    //    from stops it.
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;
    let foreign = format!("http://{addr}/files/{id}");
    driver
        .execute(
            "const f = document.getElementById('replay-frame');
             const u = new URL(f.src);
             u.searchParams.set('source', arguments[0]);
             f.src = u.toString();",
            vec![serde_json::json!(foreign)],
        )
        .await
        .map_err(|e| e.to_string())?;
    enter_replay_frame(driver).await?;
    if renders_within(driver, 8).await? {
        return Err("the viewer replayed a WACZ from another origin".into());
    }
    if !deep_contains(driver, "only this archive").await? {
        return Err("the frame did not say why it refused the foreign WACZ".into());
    }
    driver
        .enter_default_frame()
        .await
        .map_err(|e| e.to_string())?;

    // 3. An ordinary replay, which installs the service worker on the replay
    //    origin, and shows the guard lets indice's own replay through.
    driver.goto(&viewer).await.map_err(|e| e.to_string())?;
    enter_replay_frame(driver).await?;
    if !renders_within(driver, 45).await? {
        let diag = diagnostics(driver).await.unwrap_or_else(|e| e);
        return Err(format!("indice's own replay did not render.\nDIAG: {diag}"));
    }
    driver
        .enter_default_frame()
        .await
        .map_err(|e| e.to_string())?;

    // 4. The shell, opened directly again, now served by the worker without
    //    asking the server. This is the case only the guard can catch.
    driver.goto(&shell).await.map_err(|e| e.to_string())?;
    let controlled = driver
        .execute("return !!navigator.serviceWorker.controller;", vec![])
        .await
        .map_err(|e| e.to_string())?
        .json()
        .as_bool()
        .unwrap_or(false);
    if !controlled {
        return Err("expected the service worker to serve the shell by now".into());
    }
    if renders_within(driver, 8).await? {
        return Err("the shell replayed when opened directly, served by the worker".into());
    }
    Ok(())
}

/// Percent-encode a URL for use as one query parameter's value.
fn url_escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A crawl added by URL replays, by way of its own `/files/{id}`.
///
/// The replay origin replays only this server's own paths, so the viewer is
/// handed `/files/{id}` for every crawl, and for one added by URL that path
/// redirects to where the WACZ lives. Here it lives on a plain static host
/// that does what a real one (S3, nginx) does: byte ranges, `HEAD` with a
/// length, and CORS for any origin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn a_crawl_added_by_url_replays() {
    let (remote, remote_server) = static_wacz_host(fixture("a.wacz")).await;

    // This archive, which adds that WACZ by its URL.
    let tmp = tempfile::TempDir::new().unwrap();
    let url = format!("http://{remote}/a.wacz");
    let home = tmp.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        indice_lib::index::Ingest::new(&home)
            .index_location(&url, "by-url")
            .unwrap()
    })
    .await
    .unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let crawl = &manifest.waczs[0];
    assert!(
        matches!(crawl.source, indice_lib::collections::Source::Url(_)),
        "the crawl should be held by URL, not copied"
    );
    let id = crawl.id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = async {
        // The crawl page's own Replay link, so the test follows what a reader
        // would click rather than a URL it built.
        driver
            .goto(&format!("http://{addr}/crawl/{id}"))
            .await
            .map_err(|e| e.to_string())?;
        let href = driver
            .execute(
                "const a = document.querySelector('a[href^=\"/crawl/' + arguments[0] + '/\"]');
                 return a ? a.href : '';",
                vec![serde_json::json!(id)],
            )
            .await
            .map_err(|e| e.to_string())?
            .json()
            .as_str()
            .unwrap_or("")
            .to_string();
        if href.is_empty() {
            return Err("the crawl page has no replay link".to_string());
        }
        driver.goto(&href).await.map_err(|e| e.to_string())?;
        enter_replay_frame(&driver).await?;
        if renders_within(&driver, 45).await? {
            Ok(())
        } else {
            let diag = diagnostics(&driver).await.unwrap_or_else(|e| e);
            Err(format!(
                "a crawl added by URL did not replay from {href}.\nDIAG: {diag}"
            ))
        }
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    remote_server.abort();
    result.unwrap();
}

/// A static host for one WACZ at `/a.wacz`, behaving as an object store does
/// for a public bucket: ranges and `HEAD` from `ServeFile`, and CORS headers
/// that let any page read them, ranges included.
async fn static_wacz_host(path: std::path::PathBuf) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    use axum::http::{header, HeaderValue, Method, StatusCode};
    let app = axum::Router::new()
        .route_service("/a.wacz", tower_http::services::ServeFile::new(path))
        .layer(axum::middleware::from_fn(
            |req: axum::extract::Request, next: axum::middleware::Next| async move {
                let preflight = req.method() == Method::OPTIONS;
                let mut res = if preflight {
                    axum::response::IntoResponse::into_response(StatusCode::NO_CONTENT)
                } else {
                    next.run(req).await
                };
                let h = res.headers_mut();
                h.insert(
                    header::ACCESS_CONTROL_ALLOW_ORIGIN,
                    HeaderValue::from_static("*"),
                );
                h.insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("content-range, content-length, accept-ranges"),
                );
                if preflight {
                    h.insert(
                        header::ACCESS_CONTROL_ALLOW_HEADERS,
                        HeaderValue::from_static("range"),
                    );
                }
                res
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, handle)
}

/// While a draft is being made, the editor says so and stops a second
/// request: both buttons disable, the button reads "Drafting…" and a line
/// counts the wait. Then the draft arrives. Needs editor.js, which only a
/// browser runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn the_editor_shows_a_draft_is_on_its_way() {
    use std::io::{BufRead, BufReader, Read, Write};
    // A model that takes a few seconds to answer.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        std::thread::sleep(Duration::from_secs(4));
        let content = r#"{"description": "Drafted abstract.", "narrative": "Drafted narrative."}"#;
        let answer =
            serde_json::json!({"choices": [{"message": {"role": "assistant", "content": content}}]})
                .to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{answer}",
            answer.len()
        )
        .unwrap();
    });
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "coll").unwrap();
    std::fs::write(
        tmp.path().join("config.yaml"),
        format!("llm:\n  endpoint: {endpoint}\n  model: slow-model\n"),
    )
    .unwrap();
    let (addr, server) = serve(tmp.path(), workstation()).await;

    let driver = connect().await;
    let result = async {
        driver
            .goto(format!("http://{addr}/manage/edit/coll"))
            .await
            .map_err(|e| e.to_string())?;
        driver
            .find(By::Css("button.draft"))
            .await
            .map_err(|e| e.to_string())?;
        // The page records its own state 1.2 s after the click, while the
        // draft is still pending, into sessionStorage, which survives the
        // navigation. Looking from WebDriver instead doesn't work: chromedriver
        // holds each command until the draft's navigation has finished, by
        // which time the waiting state is gone.
        driver
            .execute(
                "sessionStorage.removeItem('probe'); \
                 setTimeout(() => document.querySelector('button.draft').click(), 0); \
                 setTimeout(() => sessionStorage.setItem('probe', JSON.stringify({ \
                   disabled: [...document.querySelectorAll('form.manage-form button')].every(b => b.disabled), \
                   label: document.querySelector('button.draft').textContent, \
                   status: document.getElementById('draft-status').textContent, \
                   hidden: document.getElementById('draft-status').hidden })), 1200);",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?;

        // Then the draft arrives, as a new page.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let source = driver.source().await.map_err(|e| e.to_string())?;
            if source.contains("drafted, review before saving") {
                let probe: String = driver
                    .execute("return sessionStorage.getItem('probe') || ''", vec![])
                    .await
                    .map_err(|e| e.to_string())?
                    .convert()
                    .map_err(|e| e.to_string())?;
                let probe: serde_json::Value =
                    serde_json::from_str(&probe).map_err(|e| format!("no probe: {e} {probe:?}"))?;
                if probe["disabled"] != true {
                    return Err(format!("the buttons should be disabled while drafting: {probe}"));
                }
                if probe["label"] != "Drafting…" {
                    return Err(format!("the button should say Drafting…: {probe}"));
                }
                let status = probe["status"].as_str().unwrap_or("");
                if probe["hidden"] != false || !status.starts_with("Waiting for 127.0.0.1") {
                    return Err(format!("the wait should be counted: {probe}"));
                }
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err("the draft never arrived".to_string());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}

/// The name ReplayWeb.page stores each of indice's sources under comes from
/// its path, and nothing but indice's own paths gets one (`guard.js`). A
/// collection's manifest is stored per version, so a reader's copy of an older
/// member list is never taken for the current one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a running WebDriver (chromedriver) and browser; run with --ignored"]
async fn each_source_is_stored_under_a_name_from_its_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    indice_lib::index::index_path(&fixture("a.wacz"), tmp.path(), None, "own").unwrap();
    let manifest = indice_lib::collections::Manifest::open(&tmp.path().join("index")).unwrap();
    let id = manifest.waczs[0].id.clone();
    let (addr, server) = serve(tmp.path(), public_config(tmp.path())).await;

    let driver = connect().await;
    let result = async {
        let page_url = "https://storymaps.arcgis.com/stories/278e1b5c18a3474082e583e889705179";
        driver
            .goto(&format!(
                "http://{addr}/crawl/{id}/20260609213407/{page_url}"
            ))
            .await
            .map_err(|e| e.to_string())?;
        let replay = driver
            .execute(
                "return document.querySelector('meta[name=\"indice-replay-origin\"]').content;",
                vec![],
            )
            .await
            .map_err(|e| e.to_string())?
            .json()
            .as_str()
            .unwrap_or("")
            .to_string();
        driver
            .goto(&format!("{replay}/replay-frame"))
            .await
            .map_err(|e| e.to_string())?;
        let version = "0123456789abcdef";
        let cases = [
            ("/files/abc".to_string(), Some("abc".to_string())),
            (
                "/crawl/abc/replay.json".to_string(),
                Some("crawl_abc".to_string()),
            ),
            (
                format!("/collection/demo/replay/{version}.json"),
                Some(format!("coll_demo_{version}")),
            ),
            (
                format!("{replay}/collection/demo/replay/{version}.json"),
                Some(format!("coll_demo_{version}")),
            ),
            ("/collection/demo/replay.json".to_string(), None),
            (
                "/collection/demo/replay/0123456789ABCDEF.json".to_string(),
                None,
            ),
            ("/collection/demo/replay/0123.json".to_string(), None),
            (format!("/collection/demo/replay/{version}.json?v=2"), None),
            (format!("/collection/demo/replay/{version}"), None),
            (
                format!("http://elsewhere.example/collection/demo/replay/{version}.json"),
                None,
            ),
        ];
        for (source, expected) in cases {
            let got = driver
                .execute(
                    "const s = window.indiceSource(arguments[0]); return s ? s.coll : null;",
                    vec![serde_json::json!(source)],
                )
                .await
                .map_err(|e| e.to_string())?
                .json()
                .as_str()
                .map(str::to_string);
            if got != expected {
                return Err(format!("{source}: {got:?}, not {expected:?}"));
            }
        }
        Ok::<(), String>(())
    }
    .await;
    let _ = driver.quit().await;
    server.abort();
    result.unwrap();
}
