//! Universal extension popup & background-page bridge (`lumen_ext_bridge.js`)
//!
//! Because WebView2 `AddBrowserExtension` does not run host-registered
//! `AddScriptToExecuteOnDocumentCreated` scripts inside `chrome-extension://` pages,
//! and `chrome.tabs.query({ active: true, currentWindow: true })` often misses the
//! active host tab, Lumen stages installed/imported extensions into `%APPDATA%\lumen\wv2_staged`
//! without ever modifying the original Chrome/Edge installation directories.
//!
//! A CSP-compliant `<script src="/lumen_ext_bridge.js"></script>` tag is injected
//! idempotently into popup HTML and MV2 `background.page` HTML files.
//! Active-tab URL context stays strictly **in memory** (never persisted to `localStorage`),
//! strips sensitive query parameters (`?code=`, `?token=`, etc.), and reduces to **origin-only**
//! unless the extension's manifest declares `tabs` or `activeTab`.

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::extstore;
use crate::json::{Json, app_dir, parse_json, write_atomic};

pub const BRIDGE_VERSION: &str = "v6";

const MAX_STAGE_DEPTH: usize = 24;
const MAX_STAGE_FILES: usize = 4000;
const MAX_STAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_BRIDGE_HTML_BYTES: u64 = 2 * 1024 * 1024;

const BRIDGE_JS_TEMPLATE: &str = r#"(function(){
  if(window.__lumenExtBridgeLoaded)return;
  window.__lumenExtBridgeLoaded=true;
  var ALLOW_FULL_URL=__LUMEN_ALLOW_FULL_URL__;
  // Wipe any legacy persisted tab URLs/titles from older bridge versions.
  try{
    localStorage.removeItem('__tb_active_url');
    localStorage.removeItem('__tb_active_title');
    localStorage.removeItem('__tb_ts');
  }catch(_){}
  var SENSITIVE_RE=/^(code|state|id_token|access_token|refresh_token|token|auth|session|sessionid|sid|apikey|api_key|key|secret|sig|signature|password|passwd|pwd|oauth_token|oauth_verifier|samlrequest|samlresponse|jwt|nonce|csrf|xsrf)$/i;
  function sanitizeTabUrl(s){
    if(typeof s!=='string'||!s||s.length>4096)return '';
    if(/[\x00-\x1f\x7f\\]/.test(s))return '';
    try{
      var p=new URL(s);
      if(p.protocol!=='http:'&&p.protocol!=='https:')return '';
      if(!ALLOW_FULL_URL)return p.origin+'/';
      var del=[];
      p.searchParams.forEach(function(_,k){if(SENSITIVE_RE.test(k))del.push(k);});
      for(var i=0;i<del.length;i++)p.searchParams.delete(del[i]);
      return p.toString();
    }catch(_){return '';}
  }
  function isRealHttpUrl(s){
    if(typeof s!=='string'||!s||s.length>4096)return false;
    if(/[\x00-\x1f\x7f\\]/.test(s))return false;
    try{
      var p=new URL(s);
      return p.protocol==='http:'||p.protocol==='https:';
    }catch(_){return false;}
  }
  function cleanTitle(s){
    if(!ALLOW_FULL_URL||typeof s!=='string')return '';
    return s.replace(/[\x00-\x1f\x7f]/g,'').slice(0,512);
  }
  var targetUrl='',targetTitle='',hasParam=false;
  try{
    var u=new URL(location.href);
    if(u.searchParams.has('__tb_url')){
      hasParam=true;
      targetUrl=sanitizeTabUrl(u.searchParams.get('__tb_url')||'');
      targetTitle=cleanTitle(u.searchParams.get('__tb_title')||'');
      u.searchParams.delete('__tb_url');
      u.searchParams.delete('__tb_title');
      try{history.replaceState(null,'',u.pathname+u.search+u.hash);}catch(_){}
    }
  }catch(_){}

  function isInternalUrl(s){
    if(typeof s!=='string'||!s)return false;
    var l=s.toLowerCase();
    return l.indexOf('chrome-extension://')===0
      ||l.indexOf('extension://')===0
      ||l.indexOf('edge://')===0
      ||l.indexOf('chrome://')===0
      ||l.indexOf('about:')===0;
  }
  function cloneTab(base,u,t){
    var out={};
    if(base&&typeof base==='object'){
      for(var k in base){if(Object.prototype.hasOwnProperty.call(base,k))out[k]=base[k];}
    }
    if(typeof out.id!=='number'||isNaN(out.id))out.id=1;
    if(typeof out.index!=='number')out.index=0;
    if(typeof out.windowId!=='number')out.windowId=1;
    out.active=true;
    out.highlighted=true;
    out.status=out.status||'complete';
    out.incognito=!!out.incognito;
    if(!isRealHttpUrl(out.url)&&isRealHttpUrl(u))out.url=u;
    if(!out.title&&t)out.title=t;
    return out;
  }
  function queryAllTabs(origQ){
    return new Promise(function(resolve){
      if(typeof origQ!=='function'){resolve([]);return;}
      var settled=false;
      var finish=function(res){
        if(settled)return;
        settled=true;
        resolve(Array.isArray(res)?res:[]);
      };
      var timer=setTimeout(function(){finish([]);},250);
      try{
        if(origQ.length>=2){
          origQ({},function(res){clearTimeout(timer);finish(res);});
        }else{
          var p=origQ({});
          if(p&&typeof p.then==='function'){
            p.then(function(res){clearTimeout(timer);finish(res);})
             .catch(function(){clearTimeout(timer);finish([]);});
          }else{
            origQ({},function(res){clearTimeout(timer);finish(res);});
          }
        }
      }catch(_){
        try{
          origQ({},function(res){clearTimeout(timer);finish(res);});
        }catch(__){clearTimeout(timer);finish([]);}
      }
    });
  }
  function pickBestTab(allTabs,tUrl,tTitle){
    var liveU=tUrl,liveT=tTitle;
    var tHost='';
    try{if(isRealHttpUrl(liveU))tHost=new URL(liveU).hostname;}catch(_){}
    var nonInternal=[];
    for(var i=0;i<allTabs.length;i++){
      var tab=allTabs[i];
      if(!tab||typeof tab!=='object')continue;
      if(isInternalUrl(tab.url))continue;
      nonInternal.push(tab);
    }
    for(var i=0;i<nonInternal.length;i++){
      if(liveU&&nonInternal[i].url===liveU)return [cloneTab(nonInternal[i],liveU,liveT)];
    }
    if(tHost){
      for(var i=0;i<nonInternal.length;i++){
        try{
          if(isRealHttpUrl(nonInternal[i].url)&&new URL(nonInternal[i].url).hostname===tHost){
            return [cloneTab(nonInternal[i],liveU,liveT)];
          }
        }catch(_){}
      }
    }
    for(var i=0;i<nonInternal.length;i++){
      if(isRealHttpUrl(nonInternal[i].url))return [cloneTab(nonInternal[i],liveU,liveT)];
    }
    if(nonInternal.length>0&&isRealHttpUrl(liveU)){
      return [cloneTab(nonInternal[0],liveU,liveT)];
    }
    if(isRealHttpUrl(liveU)){
      return [cloneTab(null,liveU,liveT)];
    }
    return nonInternal;
  }
  function safeSet(obj,prop,val){
    try{obj[prop]=val;if(obj[prop]===val)return;}catch(_){}
    try{Object.defineProperty(obj,prop,{value:val,configurable:true,writable:true,enumerable:true});}catch(_){}
  }
  function isActiveQuery(q){
    if(!q||typeof q!=='object')return true;
    if(q.active===true||q.currentWindow===true||q.lastFocusedWindow===true)return true;
    return Object.keys(q).length===0;
  }
  function wrapTabsObj(tabs){
    if(!tabs||typeof tabs!=='object'||tabs.__lumenBridged)return;
    safeSet(tabs,'__lumenBridged',true);
    var origQ=typeof tabs.query==='function'?tabs.query.bind(tabs):null;
    safeSet(tabs,'query',function(q,cb){
      var run=function(){
        return queryAllTabs(origQ).then(function(all){
          var picked=pickBestTab(all,targetUrl,targetTitle);
          if(picked.length>0&&isActiveQuery(q))return picked;
          if(!origQ)return picked;
          return new Promise(function(res){
            var done=false;
            var fin=function(v){if(!done){done=true;res(Array.isArray(v)&&v.length?v:picked);}};
            setTimeout(function(){fin(picked);},250);
            try{
              var pr=origQ(q,fin);
              if(pr&&typeof pr.then==='function')pr.then(fin).catch(function(){fin(picked);});
            }catch(_){fin(picked);}
          });
        });
      };
      if(typeof cb==='function'){run().then(function(r){try{cb(r);}catch(_){}});return;}
      return run();
    });
    var origGC=typeof tabs.getCurrent==='function'?tabs.getCurrent.bind(tabs):null;
    safeSet(tabs,'getCurrent',function(cb){
      var run=function(){
        var fallback=function(){
          return queryAllTabs(origQ).then(function(all){
            var p=pickBestTab(all,targetUrl,targetTitle);
            return p[0]||undefined;
          });
        };
        if(!origGC)return fallback();
        return new Promise(function(res){
          var done=false;
          var fin=function(t){
            if(done)return;done=true;
            if(t&&isRealHttpUrl(t.url))res(t);else fallback().then(res);
          };
          setTimeout(function(){fin(null);},200);
          try{
            var pr=origGC(fin);
            if(pr&&typeof pr.then==='function')pr.then(fin).catch(function(){fin(null);});
          }catch(_){fin(null);}
        });
      };
      if(typeof cb==='function'){run().then(function(r){try{cb(r);}catch(_){}});return;}
      return run();
    });
    var origReload=typeof tabs.reload==='function'?tabs.reload.bind(tabs):null;
    safeSet(tabs,'reload',function(tabId,props,cb){
      var callback=typeof props==='function'?props:cb;
      var notifyHost=function(){
        try{if(window.chrome&&window.chrome.webview)window.chrome.webview.postMessage('lumen_ext_reload_active');}catch(_){}
      };
      if(!origReload||tabId===1){
        notifyHost();
        if(typeof callback==='function'){try{callback();}catch(_){}return;}
        return Promise.resolve();
      }
      var p=new Promise(function(resolve){
        try{
          var r=origReload(tabId,typeof props==='object'?props:undefined,function(){
            if(window.chrome&&window.chrome.runtime&&window.chrome.runtime.lastError){notifyHost();}
            resolve();
          });
          if(r&&typeof r.then==='function')r.then(resolve).catch(function(){notifyHost();resolve();});
        }catch(_){notifyHost();resolve();}
      });
      if(typeof callback==='function'){p.then(callback);return;}
      return p;
    });
    var origGet=typeof tabs.get==='function'?tabs.get.bind(tabs):null;
    safeSet(tabs,'get',function(tabId,cb){
      var run=function(){
        var fallback=function(){
          return queryAllTabs(origQ).then(function(all){
            var p=pickBestTab(all,targetUrl,targetTitle);
            return p[0]||cloneTab(null,targetUrl,targetTitle);
          });
        };
        if(!origGet||tabId===1)return fallback();
        return new Promise(function(res){
          var done=false;
          var fin=function(t){
            if(done)return;done=true;
            if(t&&isRealHttpUrl(t.url))res(t);else fallback().then(res);
          };
          setTimeout(function(){fin(null);},200);
          try{
            var pr=origGet(tabId,fin);
            if(pr&&typeof pr.then==='function')pr.then(fin).catch(function(){fin(null);});
          }catch(_){fin(null);}
        });
      };
      if(typeof cb==='function'){run().then(function(r){try{cb(r);}catch(_){}});return;}
      return run();
    });
  }
  try{
    if(window.chrome){
      if(!window.chrome.tabs)safeSet(window.chrome,'tabs',{});
      if(window.chrome.tabs)wrapTabsObj(window.chrome.tabs);
    }
  }catch(_){}
  try{
    if(window.browser){
      if(!window.browser.tabs)safeSet(window.browser,'tabs',{});
      if(window.browser.tabs)wrapTabsObj(window.browser.tabs);
    }
  }catch(_){}

  if(hasParam){
    var lastW=0,lastH=0;
    var postSize=function(){
      try{
        if(!window.chrome||!window.chrome.webview)return;
        var de=document.documentElement,b=document.body;
        var w=0,h=0;
        if(b){
          var br=b.getBoundingClientRect();
          if(br&&br.width>0&&br.width<de.clientWidth)w=Math.max(w,br.width);
          if(br&&br.height>0)h=Math.max(h,br.height);
          var ch=b.children||[];
          for(var i=0;i<ch.length;i++){
            var cs=getComputedStyle(ch[i]);
            if(cs.display==='none'||cs.visibility==='hidden')continue;
            var cr=ch[i].getBoundingClientRect();
            if(cr.width>0&&cr.height>0){
              w=Math.max(w,cr.right);
              h=Math.max(h,cr.bottom);
            }
          }
          w=Math.max(w,b.scrollWidth||0);
          h=Math.max(h,b.scrollHeight||0);
        }
        if(de){
          if(de.scrollWidth>de.clientWidth)w=Math.max(w,de.scrollWidth);
          h=Math.max(h,de.scrollHeight||0);
        }
        w=Math.min(1600,Math.ceil(w));h=Math.min(1200,Math.ceil(h));
        if(w>=180&&h>=120&&(Math.abs(w-lastW)>4||Math.abs(h-lastH)>4)){
          lastW=w;lastH=h;
          window.chrome.webview.postMessage('lumen_ext_resize:'+w+'x'+h);
        }
      }catch(_){}
    };
    window.addEventListener('DOMContentLoaded',function(){
      setTimeout(postSize,80);
      setTimeout(postSize,260);
      if(typeof ResizeObserver==='function'&&document.body){
        try{new ResizeObserver(function(){postSize();}).observe(document.body);}catch(_){}
      }
    });
    window.addEventListener('load',function(){setTimeout(postSize,120);});
  }
})();
"#;

pub fn staged_root() -> PathBuf {
    app_dir().join("wv2_staged")
}

pub fn needs_profile_bridge_reload() -> bool {
    let p = staged_root().join("profile_bridge_ver.txt");
    match std::fs::read_to_string(p) {
        Ok(s) => s.trim() != BRIDGE_VERSION,
        Err(_) => true,
    }
}

pub fn mark_profile_bridge_reloaded() {
    let root = staged_root();
    let _ = write_atomic(&root.join("profile_bridge_ver.txt"), BRIDGE_VERSION.as_bytes());
}

pub(crate) fn path_hash_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.trim().to_ascii_lowercase().as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{h:016x}")
}

fn manifest_allows_full_tab_url(ext_dir: &Path) -> bool {
    let mf = ext_dir.join("manifest.json");
    let Ok(meta) = std::fs::metadata(&mf) else {
        return false;
    };
    if meta.len() > MAX_MANIFEST_BYTES {
        return false;
    }
    let Ok(raw) = std::fs::read_to_string(mf) else {
        return false;
    };
    let Ok(j) = parse_json(&raw) else {
        return false;
    };
    j.get("permissions")
        .and_then(Json::as_arr)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Json::as_str)
                .any(|p| p == "tabs" || p == "activeTab")
        })
}

fn render_bridge_js(allow_full_url: bool) -> String {
    BRIDGE_JS_TEMPLATE.replace(
        "__LUMEN_ALLOW_FULL_URL__",
        if allow_full_url { "true" } else { "false" },
    )
}

fn file_stamp(path: &Path) -> (u64, u128) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (meta.len(), mtime)
}

fn manifest_stamp(orig_dir: &Path) -> Option<(u64, u128)> {
    let mf = orig_dir.join("manifest.json");
    let meta = std::fs::metadata(&mf).ok()?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

fn copy_tree_skip_metadata(
    src: &Path,
    dst: &Path,
    depth: usize,
    files: &mut usize,
    bytes: &mut u64,
) -> Result<(), String> {
    if depth > MAX_STAGE_DEPTH {
        return Err("extension directory nesting too deep".into());
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("stage dir error: {e}"))?;
    let rd = std::fs::read_dir(src).map_err(|e| format!("stage read error ({:?}): {e}", src))?;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.eq_ignore_ascii_case("_metadata") {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(&name);
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            copy_tree_skip_metadata(&sp, &dp, depth + 1, files, bytes)?;
        } else if ft.is_file() {
            let fsize = entry.metadata().map(|m| m.len()).unwrap_or(0);
            *files += 1;
            *bytes = bytes.saturating_add(fsize);
            if *files > MAX_STAGE_FILES || *bytes > MAX_STAGE_BYTES {
                return Err("extension exceeds staging limits".into());
            }
            std::fs::copy(&sp, &dp).map_err(|e| format!("stage copy error ({name_str}): {e}"))?;
            if let Ok(m) = std::fs::metadata(&dp) {
                let mut p = m.permissions();
                if p.readonly() {
                    p.set_readonly(false);
                    let _ = std::fs::set_permissions(&dp, p);
                }
            }
        }
    }
    Ok(())
}

/// Checks if an HTML file already contains a real `/lumen_ext_bridge.js` `<script` tag
/// outside HTML comments (avoids false positives in comments).
fn has_bridge_script_tag(raw: &str) -> bool {
    let b = raw.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i..].starts_with(b"<!--") {
            if let Some(end) = raw[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            return false;
        }
        if b[i] == b'<' {
            if let Some(end) = b[i..].iter().position(|&c| c == b'>') {
                let tag = &raw[i + 1..i + end];
                let t = tag.trim_start();
                if t.len() >= 6
                    && t[..6].eq_ignore_ascii_case("script")
                    && t.as_bytes()
                        .get(6)
                        .is_some_and(|c| c.is_ascii_whitespace())
                    && tag.contains("/lumen_ext_bridge.js")
                {
                    return true;
                }
                i += end + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Finds insertion offset immediately after `<head ...>` or `<!doctype ...>` outside comments.
fn find_bridge_insert_offset(raw: &str) -> usize {
    let b = raw.as_bytes();
    let mut i = 0usize;
    let mut doctype_end: Option<usize> = None;
    while i < b.len() {
        if b[i..].starts_with(b"<!--") {
            if let Some(end) = raw[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            break;
        }
        if b[i] == b'<' {
            let Some(rel_gt) = b[i..].iter().position(|&c| c == b'>') else {
                break;
            };
            let inside = raw[i + 1..i + rel_gt].trim_start();
            let ib = inside.as_bytes();
            if ib.len() >= 4
                && ib[..4].eq_ignore_ascii_case(b"head")
                && ib
                    .get(4)
                    .is_none_or(|&c| c.is_ascii_whitespace() || c == b'/')
            {
                return i + rel_gt + 1;
            }
            if doctype_end.is_none()
                && ib.len() >= 8
                && ib[..8].eq_ignore_ascii_case(b"!doctype")
                && ib.get(8).is_some_and(|&c| c.is_ascii_whitespace())
            {
                doctype_end = Some(i + rel_gt + 1);
            }
            i += rel_gt + 1;
            continue;
        }
        i += 1;
    }
    doctype_end.unwrap_or(0)
}

fn inject_bridge_script_into_html(stage_root: &Path, html_path: &Path) -> Result<(), String> {
    if !html_path.is_file() {
        return Ok(());
    }
    let root_canon = std::fs::canonicalize(stage_root)
        .map_err(|e| format!("stage root canonicalize error: {e}"))?;
    let file_canon = std::fs::canonicalize(html_path)
        .map_err(|e| format!("HTML canonicalize error: {e}"))?;
    if !file_canon.starts_with(&root_canon) {
        return Err("refused bridge injection outside staged extension dir".into());
    }
    let meta = std::fs::metadata(&file_canon)
        .map_err(|e| format!("HTML stat error ({:?}): {e}", html_path))?;
    if meta.len() > MAX_BRIDGE_HTML_BYTES {
        return Err("extension HTML exceeds bridge injection size cap".into());
    }

    let raw = std::fs::read_to_string(&file_canon)
        .map_err(|e| format!("HTML read error ({:?}): {e}", html_path))?;
    if has_bridge_script_tag(&raw) {
        return Ok(());
    }
    let tag = "<script src=\"/lumen_ext_bridge.js\"></script>";
    let insert_at = find_bridge_insert_offset(&raw);
    let mut patched = String::with_capacity(raw.len() + tag.len() + 2);
    patched.push_str(&raw[..insert_at]);
    patched.push_str(tag);
    patched.push_str(&raw[insert_at..]);
    write_atomic(&file_canon, patched.as_bytes())
}

fn is_windows_reserved_stem(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn clean_rel_html_path(raw: &str) -> Option<PathBuf> {
    let no_q = raw.split(['?', '#']).next().unwrap_or("").trim();
    if no_q.contains("://") || no_q.starts_with("//") || no_q.contains(':') {
        return None;
    }
    let trimmed = no_q.trim_start_matches("./").trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.chars().any(|c| c.is_control())
    {
        return None;
    }
    let mut pb = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "."
            || seg == ".."
            || seg.ends_with('.')
            || seg.ends_with(' ')
            || is_windows_reserved_stem(seg)
        {
            return None;
        }
        pb.push(seg);
    }
    if pb.as_os_str().is_empty()
        || pb.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        None
    } else {
        Some(pb)
    }
}

fn background_page_path(manifest_dir: &Path) -> Option<String> {
    let mf = manifest_dir.join("manifest.json");
    if std::fs::metadata(&mf).ok()?.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let raw = std::fs::read_to_string(mf).ok()?;
    let j = parse_json(&raw).ok()?;
    j.get("background")
        .and_then(|bg| bg.get("page"))
        .and_then(Json::as_str)
        .map(|s| s.to_string())
}

/// Copies the extension into `wv2_staged` (leaving the original untouched), writes
/// `lumen_ext_bridge.js`, and idempotently wires popup + MV2 background HTML files.
pub fn stage_extension(orig_dir: &Path) -> Result<PathBuf, String> {
    let Some((m_len, m_mtime)) = manifest_stamp(orig_dir) else {
        return Err("missing or oversized manifest.json".into());
    };
    let allow_full_url = manifest_allows_full_tab_url(orig_dir);
    let orig_ui = extstore::read_manifest_ui(orig_dir);
    let orig_pop_rel = orig_ui.popup.as_deref().and_then(clean_rel_html_path);
    let orig_bg_rel = background_page_path(orig_dir)
        .as_deref()
        .and_then(clean_rel_html_path);
    let (p_len, p_mtime) = orig_pop_rel
        .as_ref()
        .map(|r| file_stamp(&orig_dir.join(r)))
        .unwrap_or((0, 0));
    let (b_len, b_mtime) = orig_bg_rel
        .as_ref()
        .map(|r| file_stamp(&orig_dir.join(r)))
        .unwrap_or((0, 0));

    let orig_str = orig_dir.to_string_lossy().into_owned();
    let orig_low = orig_str.trim().to_ascii_lowercase();
    let dest = staged_root().join(path_hash_hex(&orig_low));
    let meta_path = dest.join("lumen_ext_bridge.meta");
    let expected_meta = format!(
        "{BRIDGE_VERSION}\n{orig_low}\n{m_len}\n{m_mtime}\n{p_len}\n{p_mtime}\n{b_len}\n{b_mtime}\n{}",
        if allow_full_url { 1 } else { 0 }
    );

    if dest.join("manifest.json").is_file() && dest.join("lumen_ext_bridge.js").is_file() {
        if let Ok(saved) = std::fs::read_to_string(&meta_path) {
            if saved.trim() == expected_meta {
                return Ok(dest);
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dest);
    let res = (|| -> Result<(), String> {
        let mut files = 0usize;
        let mut bytes = 0u64;
        copy_tree_skip_metadata(orig_dir, &dest, 0, &mut files, &mut bytes)?;
        let js = render_bridge_js(allow_full_url);
        write_atomic(&dest.join("lumen_ext_bridge.js"), js.as_bytes())?;

        if let Some(pop) = orig_pop_rel {
            inject_bridge_script_into_html(&dest, &dest.join(pop))?;
        }
        if let Some(bg) = orig_bg_rel {
            inject_bridge_script_into_html(&dest, &dest.join(bg))?;
        }
        write_atomic(&meta_path, expected_meta.as_bytes())
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lumen_stage_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn mv3_staging_respects_tab_permission_and_drops_local_storage() {
        let src = mk_tmp("mv3_no_tabs");
        std::fs::create_dir_all(src.join("interface/popup")).unwrap();
        std::fs::write(
            src.join("manifest.json"),
            r#"{"manifest_version":3,"name":"NoTabs","version":"1.0","permissions":["storage"],"action":{"default_popup":"interface/popup/index.html"}}"#,
        )
        .unwrap();
        std::fs::write(
            src.join("interface/popup/index.html"),
            "<!doctype html><html><head></head><body>Hi</body></html>",
        )
        .unwrap();

        let staged = stage_extension(&src).unwrap();
        let js = std::fs::read_to_string(staged.join("lumen_ext_bridge.js")).unwrap();
        assert!(js.contains("var ALLOW_FULL_URL=false;"));
        assert!(js.contains("localStorage.removeItem('__tb_active_url')"));
        assert!(!js.contains("localStorage.setItem("));
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&staged);

        // Extension declaring `activeTab` gets sanitized full URL in memory only.
        let src2 = mk_tmp("mv3_active_tab");
        std::fs::write(
            src2.join("manifest.json"),
            r#"{"manifest_version":3,"name":"WithTab","version":"1.0","permissions":["activeTab"]}"#,
        )
        .unwrap();
        let staged2 = stage_extension(&src2).unwrap();
        let js2 = std::fs::read_to_string(staged2.join("lumen_ext_bridge.js")).unwrap();
        assert!(js2.contains("var ALLOW_FULL_URL=true;"));
        let _ = std::fs::remove_dir_all(&src2);
        let _ = std::fs::remove_dir_all(&staged2);
    }

    #[test]
    fn oversized_html_rejected_before_read() {
        let src = mk_tmp("oversized_html");
        std::fs::write(
            src.join("manifest.json"),
            r#"{"manifest_version":3,"name":"Big","version":"1.0","action":{"default_popup":"big.html"}}"#,
        )
        .unwrap();
        std::fs::write(src.join("big.html"), vec![b'a'; (MAX_BRIDGE_HTML_BYTES + 1) as usize])
            .unwrap();
        let err = stage_extension(&src).unwrap_err();
        assert!(err.contains("size cap"));
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn traversal_and_comment_edge_cases() {
        assert!(clean_rel_html_path("../evil.html").is_none());
        assert!(clean_rel_html_path("C:evil.html").is_none());
        assert!(clean_rel_html_path("COM0.html").is_none());
        assert!(clean_rel_html_path("//evil.com/a.html").is_none());
        assert!(!has_bridge_script_tag("<!-- lumen_ext_bridge.js --><html></html>"));
        assert!(has_bridge_script_tag("<script src=\"/lumen_ext_bridge.js\"></script>"));
    }
}
