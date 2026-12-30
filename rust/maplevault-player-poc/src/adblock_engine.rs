use adblock::request::Request;
use adblock::Engine;
use regex::Regex;
use std::collections::HashSet;
use url::Url;

use crate::request_context::PlayerRequestRegistry;

/// Standard browser User-Agent matching `PLAYER_USER_AGENT` in `playerProtection.ts`.
pub const PLAYER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Mirrors `ADBLOCK_CSS` in `app/desktop/electron/adblock/playerProtection.ts`.
/// The `:not(:has(...))` guards are critical so player controls never disappear.
pub const ADBLOCK_CSS: &str = r#"
  div[style*="z-index: 2147483647"]:not(:has(video, iframe, canvas, object, embed)),
  div[style*="z-index: 999999"]:not(:has(video, iframe, canvas, object, embed)),
  div[style*="z-index: 99999"]:not(:has(video, iframe, canvas, object, embed)),
  div[style*="z-index: 9999"][style*="position: fixed"]:not(:has(video, iframe, canvas, object, embed)),
  div[style*="z-index: 9999"][style*="position: absolute"]:not(:has(video, iframe, canvas, object, embed)) {
    display: none !important;
    pointer-events: none !important;
  }
  iframe[src="about:blank"],
  iframe[src=""],
  iframe[width="0"],
  iframe[height="0"],
  iframe[style*="display: none"],
  iframe[style*="visibility: hidden"] {
    display: none !important;
  }
  .popunder, .popup, #pop-up, .pop-up,
  .ad-overlay, .ad_overlay, #ad-overlay,
  .ad-container, .ad_container,
  .ads-container, .ads_container,
  [class*="popunder"], [class*="popup-ad"],
  [id*="popunder"], [id*="popup-ad"],
  [class*="ad-banner"], [class*="ad_banner"],
  [class*="overlay-ad"], [class*="overlay_ad"],
  div[class*="-ads-"], div[class*="_ads_"],
  div[id*="-ads-"], div[id*="_ads_"],
  .banner-ad, #banner-ad,
  a[href*="/ads/"], a[href*="/adserver/"],
  a[onclick*="popunder"], a[onclick*="popup"],
  a[target="_blank"][rel*="nofollow"][style*="z-index"],
  div[style*="opacity: 0"][style*="position: absolute"][style*="z-index"]:not(:has(video, iframe, canvas, object, embed)),
  div[style*="background: transparent"][style*="position: absolute"][style*="cursor: pointer"]:not(:has(video, iframe, canvas, object, embed)),
  a[style*="position: absolute"][style*="z-index"][style*="width: 100%"][style*="height: 100%"] {
    display: none !important;
    pointer-events: none !important;
    visibility: hidden !important;
    opacity: 0 !important;
    width: 0 !important;
    height: 0 !important;
  }
"#;

/// Mirrors `ADBLOCK_JS` in `app/desktop/electron/adblock/playerProtection.ts`.
pub const ADBLOCK_JS: &str = r#"
  (function() {
    window.open = function() {
      console.log('[MapleVault AdBlock] window.open bloqueado');
      return null;
    };
    try {
      window.alert = function() { return undefined; };
      window.confirm = function() { return false; };
      window.prompt = function() { return null; };
    } catch (_) {}

    const BLOCKED_KEYWORDS = [
      'doubleclick', 'googlesyndication', 'googleadservices', 'adservice',
      'imasdk.googleapis.com', 'ima3.js', '2mdn.net', 'fundingchoicesmessages',
      'connatix', 'feafree', 'ad.turn.com', 'ads-twitter', 'cleargreenvest',
      'yfdpco8', 'mc.yandex', 'top-fwz1.mail.ru', 'outbrain', 'pubfuture',
      'vdo.ai', 'anyclip', 'jwpltx', 'adsco.re', 'popunder', 'popads',
      'popcash', 'adsterra', 'exoclick', 'trafficjunky', 'juicyads',
      'propellerads', 'monetag', 'acscdn', 'dtscout', 'onclickalgo',
      'onclickperformance', 'highperformanceformat', 'profitablecpmrate',
      'alwingulla', 'pemsrv', 'mgid.com', 'adskeeper', 'bet365', '1xbet',
      'stripchat', 'chaturbate', 'bongacams', 'dolohen', 'glizauvo', 'bidgear',
      'wpadmngr', 'rtmark.net', 'pushame', 'vast.xml', '/vpaid', '/prebid',
      'springserve', 'spotxchange', 'stickyadstv', 'taboola', 'teads.tv',
      'smartclip', 'doubleverify', 'pubmatic', 'rubiconproject', 'openx.net',
      'criteo', 'appnexus', 'adnxs', 'zedo.com'
    ];

    function isBlockedAdUrl(raw) {
      if (typeof raw !== 'string' || !raw) return false;
      const lower = raw.toLowerCase();
      return BLOCKED_KEYWORDS.some(b => lower.includes(b));
    }

    // Patch HTMLScriptElement.prototype.src and HTMLIFrameElement.prototype.src
    try {
      const scriptDesc = Object.getOwnPropertyDescriptor(HTMLScriptElement.prototype, 'src');
      if (scriptDesc && scriptDesc.set) {
        Object.defineProperty(HTMLScriptElement.prototype, 'src', {
          configurable: true,
          enumerable: scriptDesc.enumerable,
          get: scriptDesc.get,
          set: function(value) {
            if (isBlockedAdUrl(String(value || ''))) {
              console.log('[MapleVault AdBlock] script.src bloqueado:', String(value).slice(0, 80));
              return;
            }
            return scriptDesc.set.call(this, value);
          }
        });
      }
      const iframeDesc = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'src');
      if (iframeDesc && iframeDesc.set) {
        Object.defineProperty(HTMLIFrameElement.prototype, 'src', {
          configurable: true,
          enumerable: iframeDesc.enumerable,
          get: iframeDesc.get,
          set: function(value) {
            if (isBlockedAdUrl(String(value || ''))) {
              console.log('[MapleVault AdBlock] iframe.src bloqueado:', String(value).slice(0, 80));
              return;
            }
            return iframeDesc.set.call(this, value);
          }
        });
      }
    } catch (_) {}

    // Patch fetch & XMLHttpRequest against ad/VAST/VPAID/popunder calls
    try {
      if (typeof window.fetch === 'function') {
        const origFetch = window.fetch.bind(window);
        window.fetch = function(input, init) {
          const rawUrl = typeof input === 'string' ? input : (input && input.url ? input.url : '');
          if (isBlockedAdUrl(rawUrl)) {
            console.log('[MapleVault AdBlock] fetch bloqueado:', String(rawUrl).slice(0, 80));
            return Promise.resolve(new Response('', { status: 204, statusText: 'Blocked' }));
          }
          return origFetch(input, init);
        };
      }
      if (typeof XMLHttpRequest === 'function' && XMLHttpRequest.prototype.open) {
        const origOpen = XMLHttpRequest.prototype.open;
        XMLHttpRequest.prototype.open = function(method, url) {
          if (isBlockedAdUrl(String(url || ''))) {
            console.log('[MapleVault AdBlock] XHR bloqueado:', String(url).slice(0, 80));
            this.__mvBlocked = true;
            return origOpen.call(this, method, 'about:blank');
          }
          this.__mvBlocked = false;
          return origOpen.apply(this, arguments);
        };
        const origSend = XMLHttpRequest.prototype.send;
        XMLHttpRequest.prototype.send = function() {
          if (this.__mvBlocked) return;
          return origSend.apply(this, arguments);
        };
      }
    } catch (_) {}

    const originalCreateElement = document.createElement.bind(document);
    document.createElement = function(tag) {
      const el = originalCreateElement(tag);
      const lowerTag = typeof tag === 'string' ? tag.toLowerCase() : '';
      if (lowerTag === 'iframe' || lowerTag === 'script') {
        const originalSetAttribute = el.setAttribute.bind(el);
        el.setAttribute = function(name, value) {
          if (String(name || '').toLowerCase() === 'src' && isBlockedAdUrl(String(value || ''))) {
            console.log('[MapleVault AdBlock] ' + lowerTag + ' bloqueado:', String(value).slice(0, 80));
            return;
          }
          return originalSetAttribute(name, value);
        };
      }
      return el;
    };

    const MEDIA_SELECTOR = 'video, audio, iframe, canvas, object, embed';
    function holdsMedia(element) {
      return Boolean(element.querySelector(MEDIA_SELECTOR) || element.closest(MEDIA_SELECTOR));
    }

    function isInvisibleOverlay(node) {
      if (!node || !node.getBoundingClientRect || holdsMedia(node)) return false;
      const style = window.getComputedStyle ? window.getComputedStyle(node) : null;
      if (!style) return false;
      const pos = style.position;
      if (pos !== 'fixed' && pos !== 'absolute') return false;
      const z = parseInt(style.zIndex || '0', 10);
      if (!Number.isFinite(z) || z < 100) return false;
      const rect = node.getBoundingClientRect();
      const vw = window.innerWidth || 1;
      const vh = window.innerHeight || 1;
      if (rect.width < vw * 0.65 || rect.height < vh * 0.65) return false;
      const bg = (style.backgroundColor || '').toLowerCase();
      const op = parseFloat(style.opacity || '1');
      return op <= 0.05 || bg === 'transparent' || bg === 'rgba(0, 0, 0, 0)';
    }

    // Intercept popup/ad anchor clicks and invisible click-hijacker overlays
    document.addEventListener('click', function(ev) {
      try {
        const target = ev.target;
        if (target && target.nodeType === 1 && target.tagName !== 'VIDEO' && isInvisibleOverlay(target)) {
          ev.preventDefault();
          ev.stopPropagation();
          ev.stopImmediatePropagation();
          target.remove();
          console.log('[MapleVault AdBlock] overlay click-hijacker eliminado');
          return false;
        }
        const anchor = target && target.closest ? target.closest('a[href]') : null;
        if (!anchor) return;
        const href = String(anchor.getAttribute('href') || '').toLowerCase();
        const isBlank = anchor.getAttribute('target') === '_blank';
        if (isBlockedAdUrl(href)) {
          ev.preventDefault();
          ev.stopPropagation();
          return false;
        }
        if (isBlank && /^https?:\/\//.test(href)) {
          const targetHost = new URL(href).hostname;
          if (targetHost && targetHost !== window.location.hostname) {
            ev.preventDefault();
            ev.stopPropagation();
            return false;
          }
        }
      } catch (_) {}
    }, true);

    function cleanOverlays() {
      const allNodes = document.querySelectorAll('div[style], a[style]');
      allNodes.forEach(node => {
        const style = (node.getAttribute('style') || '').toLowerCase();
        const isOverlay = style.includes('z-index') &&
          (style.includes('position: fixed') || style.includes('position: absolute')) &&
          (style.includes('width: 100%') || style.includes('inset: 0') || style.includes('top: 0'));
        const isTransparent = style.includes('opacity: 0') || style.includes('background: transparent') || style.includes('background-color: transparent');
        if ((isOverlay && isTransparent && !holdsMedia(node)) || isInvisibleOverlay(node)) {
          node.remove();
        }
      });
    }
    let cleanTimer = null;
    function scheduleClean() {
      if (cleanTimer) return;
      cleanTimer = setTimeout(function() {
        cleanTimer = null;
        cleanOverlays();
      }, 150);
    }
    setInterval(cleanOverlays, 2500);
    if (typeof MutationObserver === 'function') {
      const obs = new MutationObserver(scheduleClean);
      if (document.documentElement) {
        obs.observe(document.documentElement, { childList: true, subtree: true });
      }
    }
    if (document.readyState === 'complete') cleanOverlays();
    else window.addEventListener('load', cleanOverlays);
  })();
"#;

/// Full deduplicated blacklist from `app/desktop/electron/adblock/filterRules.ts`.
pub const AD_DOMAIN_BLACKLIST: &[&str] = &[
    // Google Ads
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "pagead2.googlesyndication.com",
    "adservice.google.com",
    // Major ad networks
    "adcolony.com",
    "adform.net",
    "admob.com",
    "adsrvr.org",
    "adtechus.com",
    "advertising.com",
    "appnexus.com",
    "bidswitch.net",
    "casalemedia.com",
    "criteo.com",
    "criteo.net",
    "demdex.net",
    "exoclick.com",
    "exponential.com",
    "eyereturn.com",
    "flashtalking.com",
    "indexexchange.com",
    "inmobi.com",
    "mopub.com",
    "openx.net",
    "pubmatic.com",
    "quantserve.com",
    "revenuehits.com",
    "richrelevance.com",
    "rubiconproject.com",
    "scorecardresearch.com",
    "serving-sys.com",
    "sharethrough.com",
    "smaato.net",
    "smartadserver.com",
    "taboola.com",
    "tapjoy.com",
    "teads.tv",
    "tribalfusion.com",
    "turn.com",
    "undertone.com",
    "unrulymedia.com",
    "yieldmo.com",
    // Pop-ups & pop-unders
    "popads.net",
    "popcash.net",
    "popmyads.com",
    "propellerads.com",
    "propellerclick.com",
    "juicyads.com",
    "trafficjunky.com",
    "trafficfactory.biz",
    "clickadu.com",
    "hilltopads.net",
    "adsterra.com",
    "a-ads.com",
    "pushground.com",
    "evadav.com",
    "pushwoosh.com",
    // Trackers
    "facebook.net",
    "fbcdn.net",
    "hotjar.com",
    "mixpanel.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "branch.io",
    "adjust.com",
    "appsflyer.com",
    "chartbeat.com",
    "comscore.com",
    "crazyegg.com",
    "heapanalytics.com",
    "inspectlet.com",
    "kissmetrics.com",
    "mouseflow.com",
    "newrelic.com",
    "nr-data.net",
    "optimizely.com",
    "pardot.com",
    "pingdom.net",
    "sumologic.com",
    "tealiumiq.com",
    // Anime-specific ad networks
    "exosrv.com",
    "exdynsrv.com",
    "realsrv.com",
    "tsyndicate.com",
    "syndication.realsrv.com",
    "syndication.exdynsrv.com",
    "a.magsrv.com",
    "delivery.trafficjunky.net",
    "s.optad360.com",
    "cdn.optad360.com",
    "whos.amung.us",
    "disqusads.com",
    "pagead-googlehosted.l.google.com",
    "static.adsafeprotected.com",
    // Additional streaming/embed ad & popunder networks (2025-2026)
    "acscdn.com",
    "dtscout.com",
    "onclickalgo.com",
    "onclickperformance.com",
    "highperformanceformat.com",
    "profitablecpmrate.com",
    "monetag.com",
    "alwingulla.com",
    "pemsrv.com",
    "cloudatacdn.com",
    "jads.co",
    "adskeeper.com",
    "mgid.com",
    "popin.cc",
    "wpadmngr.com",
    "rtmark.net",
    "pushame.com",
    "dolohen.com",
    "glizauvo.net",
    "bidgear.com",
    "superfastcdn.com",
    "whourq.com",
    "bet365.com",
    "1xbet.com",
    "stripchat.com",
    "chaturbate.com",
    "bongacams.com",
    // Real ad/VAST/spam networks detected in live embed audit (2026)
    "imasdk.googleapis.com",
    "connatix.com",
    "feafree.org",
    "ad.turn.com",
    "static.ads-twitter.com",
    "ads-twitter.com",
    "cleargreenvest.com",
    "yfdpco8.com",
    "mc.yandex.ru",
    "top-fwz1.mail.ru",
    "outbrain.com",
    "pubfuture.com",
    "vdo.ai",
    "anyclip.com",
    "jwpltx.com",
    "s0.2mdn.net",
    "2mdn.net",
    "tpc.googlesyndication.com",
    "fundingchoicesmessages.google.com",
    "adsco.re",
    "adnxs.com",
    "agkn.com",
    "bluekai.com",
    "crwdcntrl.net",
    "doubleverify.com",
    "liadm.com",
    "rlcdn.com",
    "sitescout.com",
    "smartclip.net",
    "springserve.com",
    "spotxchange.com",
    "stickyadstv.com",
    "tremorhub.com",
    "vidible.tv",
    "zedo.com",
    "syndication.twitter.com",
    "analytics.twitter.com",
    "bat.bing.com",
    "clarity.ms",
];

/// All 29 ad URL regex patterns from `app/desktop/electron/adblock/filterRules.ts`.
pub const AD_URL_PATTERNS: &[&str] = &[
    r"(?i)/ads/",
    r"(?i)/adserver/",
    r"(?i)/popunder/",
    r"(?i)/popup[s]?/",
    r"(?i)/tracker/",
    r"(?i)/analytics/",
    r"(?i)/advert[s]?/",
    r"(?i)/sponsor/",
    r"(?i)/clicktrack",
    r"(?i)/ad[_-]?frame",
    r"(?i)/ad[_-]?click",
    r"(?i)/ad[_-]?view",
    r"(?i)/pixel[s]?/",
    r"(?i)/beacon/",
    r"(?i)/tracking/",
    r"(?i)/telemetry/",
    r"(?i)/collect\?",
    r"(?i)/impression",
    r"(?i)/prebid",
    r"(?i)/rtb",
    r"(?i)/bidder",
    r"(?i)/vast\.xml",
    r"(?i)/vpaid",
    r"(?i)/adm[_-]?",
    r"(?i)ad[_-]?unit",
    r"(?i)\.gif\?.*click",
    r"(?i)pop\.js",
    r"(?i)popunder",
    r"(?i)push[_-]?notification",
];

/// Legitimate video/CDN hosts from `DEFAULT_WHITELIST` plus player hosts (`zilla-networks.com`, `pixeldrain.com`).
pub const DEFAULT_WHITELIST: &[&str] = &[
    "localhost",
    "s4.anilist.co",
    "anilist.co",
    "jkanime.net",
    "animeflv.net",
    "animeav1.com",
    "tioanime.com",
    "ok.ru",
    "mp4upload.com",
    "streamtape.com",
    "doodstream.com",
    "filemoon.sx",
    "vidguard.to",
    "streamwish.to",
    "vidhide.com",
    "voe.sx",
    "zilla-networks.com",
    "pixeldrain.com",
    "upstream.to",
    "mixdrop.co",
    "mixdrop.to",
    "fembed.com",
    "embedsito.com",
    "yourupload.com",
    "mega.nz",
    "1fichier.com",
    "mediafire.com",
    "cdn.plyr.io",
    "cdn.jsdelivr.net",
    "cdnjs.cloudflare.com",
    "unpkg.com",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType {
    MainFrame,
    SubFrame,
    Script,
    Xhr,
    Fetch,
    Media,
    Image,
    Other,
}

impl ResourceType {
    pub fn as_adblock_str(self) -> &'static str {
        match self {
            ResourceType::MainFrame => "document",
            ResourceType::SubFrame => "subdocument",
            ResourceType::Script => "script",
            ResourceType::Xhr => "xmlhttprequest",
            ResourceType::Fetch => "fetch",
            ResourceType::Media => "media",
            ResourceType::Image => "image",
            ResourceType::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDecision {
    pub blocked: bool,
    pub reason: &'static str,
}

pub struct AdblockEngine {
    brave_engine: Engine,
    blacklist: HashSet<&'static str>,
    whitelist: HashSet<&'static str>,
    patterns: Vec<Regex>,
}

impl Default for AdblockEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AdblockEngine {
    pub fn new() -> Self {
        let mut rules: Vec<String> = AD_DOMAIN_BLACKLIST
            .iter()
            .map(|d| format!("||{d}^"))
            .collect();
        rules.push("||doubleclick.net^$third-party".to_string());
        rules.push("||pagead2.googlesyndication.com^".to_string());
        rules.push("/popunder.js$script".to_string());

        let brave_engine = Engine::new_with_list_text(rules.join("\n"));
        let blacklist = AD_DOMAIN_BLACKLIST.iter().copied().collect();
        let whitelist = DEFAULT_WHITELIST.iter().copied().collect();
        let patterns = AD_URL_PATTERNS
            .iter()
            .map(|p| Regex::new(p).expect("valid ad URL regex"))
            .collect();

        Self {
            brave_engine,
            blacklist,
            whitelist,
            patterns,
        }
    }

    pub fn blacklist_len(&self) -> usize {
        self.blacklist.len()
    }

    pub fn whitelist_len(&self) -> usize {
        self.whitelist.len()
    }

    fn host_in_set(host: &str, set: &HashSet<&'static str>) -> bool {
        let lower = host.to_ascii_lowercase();
        if set.contains(lower.as_str()) {
            return true;
        }
        let parts: Vec<&str> = lower.split('.').collect();
        for i in 1..parts.len().saturating_sub(1) {
            let parent = parts[i..].join(".");
            if set.contains(parent.as_str()) {
                return true;
            }
        }
        false
    }

    /// Used for `will-redirect` checks matching `playerProtection.ts:352-363`.
    pub fn is_blacklisted_or_ad_url(&self, url: &str) -> bool {
        if let Ok(parsed) = Url::parse(url) {
            if let Some(host) = parsed.host_str() {
                if Self::host_in_set(host, &self.blacklist) {
                    return true;
                }
            }
        }
        self.patterns.iter().any(|re| re.is_match(url))
    }

    pub fn should_block(
        &self,
        url: &str,
        source_url: &str,
        resource_type: ResourceType,
    ) -> BlockDecision {
        if matches!(resource_type, ResourceType::MainFrame | ResourceType::Media) {
            return BlockDecision {
                blocked: false,
                reason: "safe_resource_type",
            };
        }

        if let Ok(parsed) = Url::parse(url) {
            if let Some(host) = parsed.host_str() {
                if Self::host_in_set(host, &self.whitelist) {
                    return BlockDecision {
                        blocked: false,
                        reason: "whitelisted_domain",
                    };
                }
                if Self::host_in_set(host, &self.blacklist) {
                    return BlockDecision {
                        blocked: true,
                        reason: "blacklist_domain",
                    };
                }
            }
        }

        if self.patterns.iter().any(|re| re.is_match(url)) {
            return BlockDecision {
                blocked: true,
                reason: "ad_url_pattern",
            };
        }

        if let Ok(req) = Request::new(url, source_url, resource_type.as_adblock_str(), "GET") {
            if self.brave_engine.check_network_request(&req).should_block() {
                return BlockDecision {
                    blocked: true,
                    reason: "brave_adblock_engine",
                };
            }
        }

        BlockDecision {
            blocked: false,
            reason: "allowed",
        }
    }
}

/// Surgical Referer injection mirroring `installPlayerRequestHeaders` in `playerProtection.ts`.
/// MUST ONLY inject the anime-site Referer on `SubFrame` navigation — NEVER on `Xhr`/`Fetch`/`Media`.
pub fn compute_referer_header(
    request_url: &str,
    resource_type: ResourceType,
    registry: &PlayerRequestRegistry,
) -> Option<String> {
    if resource_type != ResourceType::SubFrame {
        return None;
    }
    registry.find_referer(request_url).map(str::to_string)
}

/// Builds a native WebKit Content Blocker JSON rule list for Linux WebKitGTK 4.1+.
/// Converts `AD_DOMAIN_BLACKLIST`, safe path patterns, and cosmetic overlay selectors
/// into WebKit's native C++ filter engine format so ad scripts, VAST/VPAID, IMA SDK,
/// and popups are aborted before executing or painting.
pub fn build_webkit_content_blocker_json() -> String {
    let mut rules: Vec<serde_json::Value> = Vec::with_capacity(AD_DOMAIN_BLACKLIST.len() + 24);

    for domain in AD_DOMAIN_BLACKLIST {
        let escaped = domain.replace('.', "\\.");
        // WebKitGTK's Content Rule List regex compiler forbids `|` disjunctions.
        let url_filter = format!("^https?://([a-z0-9-]+\\.)*{escaped}[/:?#]?");
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": url_filter,
                "url-filter-is-case-sensitive": false
            },
            "action": {
                "type": "block"
            }
        }));
    }

    // Safe WebKit-compatible regex patterns (no inline flags, no disjunctions, no lookarounds)
    const WEBKIT_PATH_PATTERNS: &[&str] = &[
        "/ads/",
        "/adserver/",
        "/popunder",
        "/popup[s]?/",
        "/advert[s]?/",
        "/clicktrack",
        "/ad[_-]?frame",
        "/ad[_-]?click",
        "/ad[_-]?view",
        "/prebid",
        "/vast\\.xml",
        "/vpaid",
        "ima3\\.js",
        "pop\\.js",
        "push[_-]?notification",
    ];
    for pattern in WEBKIT_PATH_PATTERNS {
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": pattern,
                "url-filter-is-case-sensitive": false,
                "load-type": ["third-party"]
            },
            "action": {
                "type": "block"
            }
        }));
    }

    // Also block high-confidence ad/popunder assets even on first-party player mirrors (no `|`)
    for pattern in ["popunder", "vast\\.xml", "/vpaid", "ima3\\.js"] {
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": pattern,
                "url-filter-is-case-sensitive": false,
                "resource-type": ["script", "raw", "popup"]
            },
            "action": {
                "type": "block"
            }
        }));
    }

    // Native CSS hiding of ad containers & overlays
    rules.push(serde_json::json!({
        "trigger": {
            "url-filter": ".*"
        },
        "action": {
            "type": "css-display-none",
            "selector": ".popunder, .popup-ad, .ad-overlay, .ad_overlay, #ad-overlay, .ad-container, .ad_container, .ads-container, .ads_container, [class*='popunder'], [id*='popunder'], [class*='ad-banner'], .banner-ad, #banner-ad, a[href*='/ads/'], a[href*='/adserver/'], a[onclick*='popunder']"
        }
    }));

    serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod webkit_blocker_tests {
    use super::*;

    #[test]
    fn builds_valid_webkit_content_blocker_json() {
        let json_str = build_webkit_content_blocker_json();
        let parsed: serde_json::Value =
            serde_json::from_str(&json_str).expect("valid JSON for WebKit content blocker");
        let rules = parsed.as_array().expect("rules array");
        assert!(rules.len() >= AD_DOMAIN_BLACKLIST.len() + 15);

        let url_filters: Vec<String> = rules
            .iter()
            .filter_map(|r| r.get("trigger")?.get("url-filter")?.as_str())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let has_css_hide = rules
            .iter()
            .any(|r| r.get("action").and_then(|a| a.get("type")).and_then(|t| t.as_str()) == Some("css-display-none"));
        assert!(has_css_hide, "missing css-display-none rule");

        for expected in [
            "imasdk\\.googleapis\\.com",
            "connatix\\.com",
            "cleargreenvest\\.com",
            "yfdpco8\\.com",
            "mc\\.yandex\\.ru",
            "vast\\.xml",
        ] {
            assert!(
                url_filters.iter().any(|f| f.contains(expected)),
                "missing expected WebKit rule fragment: {expected}"
            );
        }
        assert!(
            url_filters.iter().all(|f| !f.contains("(?i)") && !f.contains('|')),
            "WebKitGTK regex must not contain (?i) or | disjunctions"
        );
        assert!(
            url_filters.iter().all(|f| !f.contains("brittanytotalunder")),
            "must not block voe mirror host itself"
        );
    }
}
