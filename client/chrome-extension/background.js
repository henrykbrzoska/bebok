'use strict';

const STORAGE_KEY_ENGINE_URL = 'engineUrl';
const STORAGE_KEY_DIRECTORY = 'directory';
const STORAGE_KEY_REMOTE_ENABLED = 'remoteEnabled';
const STORAGE_KEY_PINNED_TOKEN = 'pinnedToken';
const STORAGE_KEY_LAST_PORT = 'lastGoodPort';
const STORAGE_KEY_AUTO_DETECT_ENABLED = 'autoDetectEnabled';
const STORAGE_KEY_PORT_SCAN_RANGE = 'portScanRange';
const STORAGE_KEY_LAST_SCAN_TIME = 'lastScanTime';
const STORAGE_KEY_BEBOK_TOKEN = 'bebokToken';
const STORAGE_KEY_FIXED_PORT = 'fixedPort';
const STORAGE_KEY_USE_FIXED_PORT = 'useFixedPort';

function buildEngineUrl(base, path) {
  const trimmed = String(base || '').trim();
  const url = new URL(trimmed);
  const [pathname, search] = String(path).split('?');
  url.pathname = url.pathname.replace(/\/+$/, '') + pathname;
  if (search) {
    for (const [key, value] of new URLSearchParams(search)) {
      url.searchParams.set(key, value);
    }
  }
  return url.toString();
}

function callApi(fn, ...args) {
  return new Promise((resolve, reject) => {
    let settled = false;
    const done = (value) => {
      if (settled) return;
      settled = true;
      const err = chrome.runtime && chrome.runtime.lastError;
      if (err) reject(new Error(err.message || String(err)));
      else resolve(value);
    };
    const returned = fn.apply(null, args.concat([done]));
    if (returned && typeof returned.then === 'function') {
      returned.then(done, (err) => {
        if (settled) return;
        settled = true;
        reject(err);
      });
    }
  });
}

async function readJsonSafe(res) {
  try {
    return await res.json();
  } catch (_) {
    return null;
  }
}

async function throwUnlessOk(res, msg) {
  if (!res.ok) {
    throw new Error(`${msg}: ${res.status} ${res.statusText}`);
  }
}

async function submitResult(id, sessionId, payload) {
  if (!_engineUrl) return;
  try {
    const url = buildEngineUrl(_engineUrl, '/browser/remote/result');
    await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id, session_id: sessionId, ...payload }),
    });
  } catch (_) {
    // Best-effort; engine timeout is the safety net.
  }
}

async function fetchPendingCommands() {
  const url = buildEngineUrl(_engineUrl, '/browser/remote/pending');
  const res = await fetch(url, { signal: AbortSignal.timeout(30_000) });
  await throwUnlessOk(res, 'GET /browser/remote/pending');
  const body = await readJsonSafe(res);
  return (body && body.commands) || [];
}

async function requireActiveTab() {
  const [tab] = await callApi(chrome.tabs.query, {
    active: true,
    lastFocusedWindow: true,
  });
  if (!tab || !tab.id) throw new Error('No active tab');
  return { tabId: tab.id, url: tab.url || '', title: tab.title || '' };
}

function normalizeTabsParams(params) {
  if (!params || typeof params !== 'object' || Array.isArray(params)) return {};
  const out = { ...params };
  if ('query' in out && (typeof out.query !== 'object' || out.query === null || Array.isArray(out.query)))
    delete out.query;
  return out;
}

async function executeInAllFrames(tabId, func, args) {
  try {
    const results = await callApi(chrome.scripting.executeScript, {
      target: { tabId, allFrames: true },
      func,
      args,
    });
    return Array.isArray(results) ? results : [];
  } catch (_) {
    const results = await callApi(chrome.scripting.executeScript, {
      target: { tabId },
      func,
      args,
    });
    return Array.isArray(results) ? results : [];
  }
}

function frameIds(results) {
  return results.map((r) => (r && typeof r.frameId === 'number' ? r.frameId : 0));
}

const handlers = {
  navigate: async (params) => {
    const { tabId } = await requireActiveTab();
    const url = params.url;
    if (!url) throw new Error('navigate: missing url');

    const updated = await callApi(chrome.tabs.update, tabId, { url });

    await new Promise((resolve, reject) => {
      const timeout = setTimeout(() => {
        chrome.tabs.onUpdated.removeListener(listener);
        reject(new Error('navigate: load timeout'));
      }, 15_000);
      function listener(id, info) {
        if (id === updated.id && info.status === 'complete') {
          clearTimeout(timeout);
          chrome.tabs.onUpdated.removeListener(listener);
          resolve();
        }
      }
      chrome.tabs.onUpdated.addListener(listener);
    });

    const tab = await callApi(chrome.tabs.get, updated.id);
    return { url: tab.url || '', title: tab.title || '' };
  },

  screenshot: async (params) => {
    const format = params.format === 'jpeg' ? 'jpeg' : 'png';
    const opts = { format };
    const dataUrl = await callApi(chrome.tabs.captureVisibleTab, null, opts);
    const prefix = 'data:image/' + format + ';base64,';
    const data =
      typeof dataUrl === 'string' && dataUrl.startsWith(prefix)
        ? dataUrl.slice(prefix.length)
        : '';
    const mediaType = 'image/' + format;
    return { data, media_type: mediaType };
  },

  evaluate: async (params) => {
    const { tabId } = await requireActiveTab();
    const js = params.js;
    if (!js) throw new Error('evaluate: missing js');

    const results = await executeInAllFrames(tabId, (code) => {
        try {
          return { value: eval(code) };
        } catch (err) {
          return { error: String(err) };
        }
      }, [js]);

    if (!results || !results.length) {
      throw new Error('evaluate: no result');
    }
    let lastError = null;
    for (const r of results) {
      const outcome = r && r.result;
      if (outcome && !outcome.error) return outcome;
      if (outcome && outcome.error) lastError = outcome.error;
    }
    if (lastError) throw new Error(lastError);
    return { value: null };
  },

  click: async (params) => {
    const { tabId, url, title } = await requireActiveTab();

    const index = params.index ?? params.nth;
    if (params.selector && index != null && Number(index) >= 0) {
      const wantId = params.frameId ?? params.frame_id;
      const clickResults = await executeInAllFrames(tabId, (selector, idx, frameId) => {
        if (frameId != null && Number(frameId) !== 0 &&
            window.__bebokFrameId !== undefined && window.__bebokFrameId !== Number(frameId)) return false;
        const list = document.querySelectorAll(selector);
        const el = list[Number(idx)];
        if (!el) return false;
        el.scrollIntoView({ block: 'center', inline: 'center' });
        el.click();
        return true;
      }, [params.selector, Number(index), wantId ?? null]);
      if (!clickResults.some((r) => r && r.result === true)) {
        throw new Error('click: no match #' + Number(index) + ' for selector in any frame: ' + params.selector);
      }
      await new Promise((r) => setTimeout(r, params.wait_ms || 150));
      return { url, title };
    }

    const frameId = params.frameId ?? params.frame_id;
    if (!params.selector && frameId != null && Number(frameId) !== 0 && params.x != null && params.y != null) {
      const wantId = Number(frameId);
      const px = params.x, py = params.y;
      const clickResults = await executeInAllFrames(tabId, (px, py, frameId) => {
        if (window.__bebokFrameId !== undefined && window.__bebokFrameId !== Number(frameId)) return false;
        if (!document.elementFromPoint(px, py) && typeof window.scrollBy === 'function') {
          document.documentElement.scrollBy(0, py - window.innerHeight / 2);
        }
        const el = document.elementFromPoint(px, py);
        if (!el) return false;
        el.scrollIntoView({ block: 'center', inline: 'center' });
        el.click();
        return true;
      }, [px, py, wantId]);
      if (!clickResults.some((r) => r && r.result === true)) {
        throw new Error('click: no element at (' + params.x + ', ' + params.y + ') in frame ' + wantId);
      }
      await new Promise((r) => setTimeout(r, params.wait_ms || 150));
      return { url, title };
    }

    const { x, y } = params;
    const clickResults = await executeInAllFrames(tabId, (selector, x, y) => {
        if (selector) {
          const el = document.querySelector(selector);
          if (!el) return false;
          el.scrollIntoView({ block: 'center', inline: 'center' });
          el.click();
          return true;
        } else if (x !== undefined && y !== undefined) {
          const el = document.elementFromPoint(x, y);
          if (!el) return false;
          el.click();
          return true;
        }
        return false;
      }, [params.selector || null, x ?? null, y ?? null]);
    if (!clickResults.some((r) => r && r.result === true)) {
      throw new Error(
        params.selector
          ? 'click: element not found in any frame: ' + params.selector
          : 'click: no element at (' + params.x + ', ' + params.y + ') in any frame'
      );
    }

    if (params.wait_ms) {
      await new Promise((r) => setTimeout(r, params.wait_ms));
    } else {
      await new Promise((r) => setTimeout(r, 150));
    }

    return { url, title };
  },

  type: async (params) => {
    const { tabId, url, title } = await requireActiveTab();
    const selector = params.selector;
    const text = params.text || '';
    if (!selector) throw new Error('type: missing selector');

    const typeResults = await executeInAllFrames(tabId, (sel, txt, clear, submit) => {
        const el = document.querySelector(sel);
        if (!el) return false;
        el.focus();
        if (clear) {
          el.value = '';
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        }
        el.value = (el.value || '') + txt;
        el.dispatchEvent(new Event('input', { bubbles: true }));
        el.dispatchEvent(new Event('change', { bubbles: true }));
        if (submit) {
          el.dispatchEvent(
            new KeyboardEvent('keydown', {
              key: 'Enter',
              code: 'Enter',
              keyCode: 13,
              bubbles: true,
            })
          );
        }
        return true;
      }, [selector, text, Boolean(params.clear), Boolean(params.submit)]);
    if (!typeResults.some((r) => r && r.result === true)) {
      throw new Error('type: element not found in any frame: ' + selector);
    }

    await new Promise((r) => setTimeout(r, 100));
    return { url, title };
  },

  getText: async (params) => {
    const { tabId, url, title } = await requireActiveTab();

    const maxChars = params.max_chars || 20000;
    const results = await executeInAllFrames(tabId, (selector, cap) => {
        const el = selector
          ? document.querySelector(selector)
          : document.body;
        if (!el) return { text: '', truncated: false };
        let text = el.innerText || '';
        const truncated = text.length > cap;
        if (truncated) text = text.slice(0, cap);
        return { text, truncated };
      }, [params.selector || null, maxChars]);

    const frames = frameIds(results);
    const parts = [];
    let truncated = false;
    let total = 0;
    results.forEach((res, i) => {
      const r = (res && res.result) || { text: '', truncated: false };
      if (r.truncated) truncated = true;
      if (!r.text) return;
      const header = frames[i] === 0 ? '' : '\n[frame ' + frames[i] + ']\n';
      const room = maxChars - total;
      if (room <= 0) { truncated = true; return; }
      const chunk = (header + r.text).slice(0, room);
      parts.push(chunk);
      total += chunk.length;
      if (chunk.length < header.length + r.text.length) truncated = true;
    });
    return { text: parts.join('\n'), url, title, truncated };
  },

  getPageContext: async (params) => {
    const { tabId } = await requireActiveTab();

    const results = await executeInAllFrames(tabId, (maxChars) => {
        const NOISE =
          'script,style,noscript,svg,canvas,template,nav,header,footer,aside,form,iframe,[aria-hidden],[hidden]';
        const CONTAINERS =
          'article,main,[role="main"],#content,#main,.markdown-body,.content';

        const clean = (root) => {
          if (!root) return '';
          const c = root.cloneNode(true);
          c.querySelectorAll(NOISE).forEach((n) => n.remove());
          return (c.textContent || '').replace(/\s+/g, ' ').trim();
        };

        let text = '';
        for (const s of CONTAINERS.split(',')) {
          const t = clean(document.querySelector(s));
          if (t.length >= 200) {
            text = t;
            break;
          }
        }
        if (!text) text = clean(document.body);
        text = text.slice(0, maxChars);

        return {
          url: location.href,
          title: document.title,
          text,
          truncated: text.length >= maxChars,
          selection: (window.getSelection() || '').toString().trim(),
          metaDescription:
            (document.querySelector('meta[name="description"]') || {}).content || '',
        };
      }, [params.max_chars || 4000]);

    let best = null;
    for (const res of results) {
      const r = res && res.result;
      if (r && (!best || (r.text || '').length > (best.text || '').length)) best = r;
    }
    return best || { url: '', title: '', text: '' };
  },

  seek: async (params) => {
    const { tabId, url, title } = await requireActiveTab();
    const delta = Number(params.seconds ?? 0);
    const absolute = params.absolute != null ? Number(params.absolute) : null;

    const results = await executeInAllFrames(tabId, (d, abs) => {
        const vids = [...document.querySelectorAll('video')];
        if (!vids.length) return null;
        let v = vids[0];
        for (const c of vids) {
          if ((c.duration || 0) > (v.duration || 0)) v = c;
        }
        if (abs != null && !Number.isNaN(abs)) {
          v.currentTime = Math.max(0, Math.min(abs, (v.duration || abs) - 0.5));
        } else if (!Number.isNaN(d) && d !== 0) {
          v.currentTime = Math.max(0, Math.min(v.currentTime + d, (v.duration || Infinity) - 0.5));
        }
        return { currentTime: v.currentTime, duration: v.duration || null, paused: v.paused };
      }, [delta, absolute]);
    const hit = results.map((r) => r && r.result).find(Boolean);
    if (!hit) throw new Error('seek: no <video> element in any frame');
    return { ...hit, url, title };
  },

  history: async (params) => {
    const { tabId } = await requireActiveTab();
    const action = params.action;

    if (action === 'reload') {
      await callApi(chrome.tabs.reload, tabId);
    } else if (action === 'back') {
      await callApi(chrome.tabs.goBack, tabId);
    } else if (action === 'forward') {
      await callApi(chrome.tabs.goForward, tabId);
    } else {
      throw new Error('history: unknown action: ' + action);
    }

    await new Promise((r) => setTimeout(r, 500));

    const tab = await callApi(chrome.tabs.get, tabId);
    return { url: tab.url || '', title: tab.title || '' };
  },

  tabs: async (params) => {
    let q;
    try {
      q = normalizeTabsParams(params);
      const tabs = await callApi(chrome.tabs.query, q);
      return tabs.map((t) => ({
        id: t.id,
        title: t.title || '',
        url: t.url || '',
        active: t.active || false,
        windowId: t.windowId,
      }));
    } catch (err) {
      if (String(err?.message || err).includes('No matching signature')) {
        const tabs = await callApi(chrome.tabs.query, {});
        return tabs.map((t) => ({
          id: t.id,
          title: t.title || '',
          url: t.url || '',
          active: t.active || false,
          windowId: t.windowId,
        }));
      }
      throw err;
    }
  },

  switchTab: async (params) => {
    const raw = params.tab_id ?? params.tabId ?? params.id;
    const tabId = Number(raw);
    if (!Number.isInteger(tabId)) {
      throw new Error('switchTab: missing or invalid tab_id (get ids from tabs)');
    }

    let tab;
    try {
      tab = await callApi(chrome.tabs.update, tabId, { active: true });
    } catch (err) {
      const msg = String(err?.message || err);
      if (/no tab with id|invalid tab id/i.test(msg)) {
        throw new Error('switchTab: no tab with id ' + tabId + ' — list tabs first');
      }
      throw err;
    }

    if (tab && tab.windowId != null) {
      try {
        await callApi(chrome.windows.update, tab.windowId, { focused: true });
      } catch (_) {
      }
    }

    const fresh = tab && tab.id != null ? await callApi(chrome.tabs.get, tab.id) : tab;
    return {
      id: fresh.id,
      title: fresh.title || '',
      url: fresh.url || '',
      active: fresh.active || false,
      windowId: fresh.windowId,
    };
  },

  find: async (params) => {
    const { tabId } = await requireActiveTab();

    const results = await executeInAllFrames(tabId, (query) => {
        const interactive =
          'a,button,input,textarea,select,[role="button"],[role="link"],[onclick]';
        const elements = [...document.querySelectorAll(interactive)];
        const visible = elements.filter((el) => {
          const r = el.getBoundingClientRect();
          return (
            r.width > 0 &&
            r.height > 0 &&
            getComputedStyle(el).visibility !== 'hidden' &&
            getComputedStyle(el).display !== 'none'
          );
        });
        return visible.map((el) => {
          const r = el.getBoundingClientRect();
          const name =
            el.getAttribute('aria-label') ||
            el.textContent.trim().slice(0, 50) ||
            el.tagName;
          const tag = el.tagName.toLowerCase();
          const id = el.id ? '#' + el.id : '';
          const cls =
            el.className && typeof el.className === 'string'
              ? '.' + el.className.trim().split(/\s+/).join('.')
              : '';
          return {
            role: tag,
            name,
            selector: tag + id + cls,
            x: Math.round(r.x + r.width / 2),
            y: Math.round(r.y + r.height / 2),
          };
        }).filter(
          (e) => !query || e.name.toLowerCase().includes(query.toLowerCase())
        );
      }, [params.query || null]);

    const elements = [];
    results.forEach((res, i) => {
      const frameId = res && typeof res.frameId === 'number' ? res.frameId : 0;
      const list = (res && res.result) || [];
      for (const el of list) elements.push({ ...el, frameId });
    });
    return { elements };
  },

  wait: async (params) => {
    const { tabId } = await requireActiveTab();
    const deadline = Date.now() + (params.timeout_ms || 5000);

    while (Date.now() < deadline) {
      const results = await executeInAllFrames(tabId, (selector, text) => {
          if (selector && !document.querySelector(selector)) return false;
          if (text && !document.body.innerText.includes(text)) return false;
          return true;
        }, [params.selector || null, params.text || null]);
      const met = results.some((r) => r && r.result === true);
      if (met) return { met: true };
      await new Promise((r) => setTimeout(r, 200));
    }
    return { met: false };
  },

  console: async (_params) => {
    return { entries: [] };
  },
};

async function dispatchCommand(cmd) {
  const handler = handlers[cmd.method];
  if (!handler) {
    return { error: 'unknown method: ' + cmd.method };
  }
  try {
    const result = await handler(cmd.params || {});
    return { result };
  } catch (err) {
    return { error: String(err.message || err) };
  }
}

async function startPollingLoop() {
  if (_pollingActive) return;
  _pollingActive = true;
  let backoff = POLL_BACKOFF_BASE_MS;

  while (_pollingActive) {
    if (!_engineUrl) {
      await new Promise((r) => setTimeout(r, 1000));
      continue;
    }
    try {
      const commands = await fetchPendingCommands();
      backoff = POLL_BACKOFF_BASE_MS;

      for (const cmd of commands) {
        try {
          const outcome = await dispatchCommand(cmd);
          await submitResult(
            cmd.id,
            cmd.session_id || '',
            outcome.error ? { error: outcome.error } : { result: outcome.result }
          );
        } catch (err) {
          await submitResult(
            cmd.id,
            cmd.session_id || '',
            { error: 'dispatch failed: ' + String(err.message || err) }
          );
        }
      }
    } catch (err) {
      console.warn('[bebok] polling error:', err.message || err);
      await new Promise((r) => setTimeout(r, backoff));
      backoff = Math.min(backoff * 2, POLL_BACKOFF_MAX_MS);
    }
  }
}

function stopPollingLoop() {
  _pollingActive = false;
}

async function registerExtension() {
  if (!_engineUrl || !_directory) return;
  try {
    const urlObj = new URL(buildEngineUrl(_engineUrl, '/browser/register'));
    urlObj.searchParams.set('session_id', 'extension');
    urlObj.searchParams.set('directory', _directory);
    await fetch(urlObj.toString(), { method: 'POST' });
  } catch (_) {
  }
}

async function sendHeartbeat() {
  if (!_engineUrl) {
    maybeAutoRecover('no-url');
    return;
  }
  try {
    const urlObj = new URL(buildEngineUrl(_engineUrl, '/browser/heartbeat'));
    urlObj.searchParams.set('session_id', 'extension');
    if (_directory) urlObj.searchParams.set('directory', _directory);
    const response = await fetch(urlObj.toString(), { method: 'POST' });
    if (response.status === 401) {
      _lastBeatAt = 0;
      _hbFailures += 1;
      _netFailStreak = 0;
      updateBadge('error');
      return;
    }
    await throwUnlessOk(response, 'POST /browser/heartbeat');
    _lastBeatAt = Date.now();
    _hbFailures = 0;
    _netFailStreak = 0;
    updateBadge('');
  } catch (_) {
    _hbFailures += 1;
    _netFailStreak += 1;
    updateBadge('!');
    if (_netFailStreak >= RECOVER_AFTER_FAILS) {
      _netFailStreak = 0;
      maybeAutoRecover('unreachable');
    }
  }
}

function actionApi() {
  if (chrome.action) return chrome.action;
  if (chrome.browserAction) return chrome.browserAction;
  return null;
}

function updateBadge(text) {
  const api = actionApi();
  if (api && api.setBadgeText) {
    api.setBadgeText({ text });
  }
}

async function maybeAutoRecover(reason) {
  try {
    if (Date.now() < _autoRecoverUntil) return;
    _autoRecoverUntil = Date.now() + RECOVER_COOLDOWN_MS;
    const stored = await readStorage();
    if (!stored.remoteEnabled) return;
    if (!stored.directory) return;
    const token = _pinnedToken || stored.pinnedToken || '';
    const result = await handleSearchLocal({
      engineUrl: stored.engineUrl || _engineUrl,
      directory: stored.directory,
      pinnedToken: token,
      preferPort: stored.lastPort || undefined,
    });
    if (result && result.ok && result.engineUrl) {
      _engineUrl = result.engineUrl;
      _directory = stored.directory;
      _pinnedToken = token;
      try {
        const port = new URL(result.engineUrl).port;
        _lastGoodPort = port ? Number(port) : 0;
      } catch (_) { }
      saveKey(STORAGE_KEY_ENGINE_URL, result.engineUrl);
      if (_lastGoodPort) saveKey(STORAGE_KEY_LAST_PORT, _lastGoodPort);
      _hbFailures = 0;
      _netFailStreak = 0;
      _lastBeatAt = Date.now();
      try {
        await registerExtension();
      } catch (_) { }
      console.info(`[bebok] auto-recovered engine (${reason}): ${result.engineUrl}`);
    }
  } catch (_) {
  }
}

let _heartbeatInterval = null;

function startHeartbeat() {
  if (_heartbeatInterval) return;
  sendHeartbeat();
  _heartbeatInterval = setInterval(sendHeartbeat, HEARTBEAT_INTERVAL_MS);
}

function stopHeartbeat() {
  if (_heartbeatInterval) {
    clearInterval(_heartbeatInterval);
    _heartbeatInterval = null;
  }
}

const KEEPALIVE_ALARM = 'bebok.keepalive';

function startKeepaliveAlarm() {
  if (!chrome.alarms) return;
  try {
    chrome.alarms.create(KEEPALIVE_ALARM, { periodInMinutes: 1 });
  } catch (_) {
    // Alarms are a safety net; the in-memory loop still runs while awake.
  }
}

function stopKeepaliveAlarm() {
  if (!chrome.alarms) return;
  try {
    chrome.alarms.clear(KEEPALIVE_ALARM);
  } catch (_) {
  }
}

if (chrome.alarms && chrome.alarms.onAlarm) {
  chrome.alarms.onAlarm.addListener((alarm) => {
    if (!alarm || alarm.name !== KEEPALIVE_ALARM) return;
    if (!_remoteEnabled) return;
    startHeartbeat();
    startPollingLoop();
  });
}

async function probeVersion(port, token) {
  try {
    const url = new URL(`http://127.0.0.1:${port}/version`);
    if (token) url.searchParams.set('token', token);
    const res = await fetch(url.toString(), { signal: AbortSignal.timeout(1000) });
    if (!res.ok) return null;
    return await res.json();
  } catch (_) {
    return null;
  }
}

async function scanPorts(rangeStart, rangeEnd, token) {
  for (let p = rangeStart; p <= rangeEnd; p++) {
    const info = await probeVersion(p, token);
    if (info) {
      return { port: p, version: info.version || 'unknown' };
    }
  }
  return null;
}

async function handleSearchLocal(payload) {
  const { engineUrl, directory, pinnedToken, preferPort } = payload || {};
  const url = engineUrl || 'http://127.0.0.1:8787';
  const u = new URL(url);
  const port = u.port ? Number(u.port) : 8787;

  const tryOne = async (tryPort, tryToken) => {
    try {
      const u2 = new URL(url);
      u2.port = tryPort;
      const finalUrl = u2.toString();
      const res = await fetch(buildEngineUrl(finalUrl, '/config?directory=' + encodeURIComponent(directory)), {
        headers: {
          'Content-Type': 'application/json',
          'Authorization': tryToken ? 'Bearer ' + tryToken : '',
        },
        signal: AbortSignal.timeout(1000),
      });
      if (res.ok) {
        let out = finalUrl;
        if (tryToken && !out.includes('token=')) {
          out += (out.includes('?') ? '&' : '?') + 'token=' + encodeURIComponent(tryToken);
        }
        return { ok: true, engineUrl: out };
      }
      if (res.status === 401) {
        return { ok: false, needsToken: true, error: 'Engine found, token needed.' };
      }
      return { ok: false, error: `HTTP ${res.status}` };
    } catch (err) {
      return { ok: false, error: String(err.message || err) };
    }
  };

  if (preferPort) {
    const res = await tryOne(preferPort, pinnedToken);
    if (res.ok) return res;
  }

  const res = await tryOne(port, pinnedToken);
  if (res.ok) return res;

  const autoDetect = await new Promise((resolve) => {
    chrome.storage.sync.get({ [STORAGE_KEY_AUTO_DETECT_ENABLED]: true }, (vals) => {
      resolve(vals[STORAGE_KEY_AUTO_DETECT_ENABLED]);
    });
  });
  if (autoDetect !== false) {
    const range = await new Promise((resolve) => {
      chrome.storage.sync.get({ [STORAGE_KEY_PORT_SCAN_RANGE]: [8780, 8790] }, (vals) => {
        resolve(vals[STORAGE_KEY_PORT_SCAN_RANGE]);
      });
    });
    const start = range[0] || 8780;
    const end = range[1] || 8790;
    for (let p = start; p <= end; p++) {
      if (p === port || p === preferPort) continue;
      const scanRes = await tryOne(p, pinnedToken);
      if (scanRes.ok) {
        saveKey(STORAGE_KEY_LAST_PORT, p);
        return scanRes;
      }
    }
  }

  return res;
}

async function handleDiscoveryStatus(payload) {
  const { directory } = payload || {};
  if (!directory) return { ok: false, error: 'Working directory is not set' };

  const stored = await readStorage();
  const token =
    new URLSearchParams(
      String(stored.engineUrl || '').split('?')[1] || ''
    ).get('token') ||
    stored.pinnedToken ||
    '';

  const range = await new Promise((resolve) => {
    chrome.storage.sync.get({ [STORAGE_KEY_PORT_SCAN_RANGE]: [8780, 8790] }, (vals) => {
      resolve(vals[STORAGE_KEY_PORT_SCAN_RANGE]);
    });
  });
  const result = await scanPorts(range[0] || 8780, range[1] || 8790, token);

  chrome.storage.sync.set({ [STORAGE_KEY_LAST_SCAN_TIME]: Date.now() });

  if (result) {
    saveKey(STORAGE_KEY_LAST_PORT, result.port);
    return { ok: true, port: result.port, version: result.version };
  }
  return { ok: false, error: 'No engine found in scan range' };
}

async function handleSetEnginePort(payload) {
  const { port } = payload || {};
  if (!port) return { ok: false, error: 'Port required' };

  await chrome.storage.sync.set({ [STORAGE_KEY_LAST_PORT]: port });
  return { ok: true };
}

let _engineUrl = '';
let _directory = '';
let _pinnedToken = '';
let _lastGoodPort = 0;
let _remoteEnabled = false;

const HEARTBEAT_INTERVAL_MS = 5_000;
const POLL_BACKOFF_BASE_MS = 1_000;
const POLL_BACKOFF_MAX_MS = 30_000;
let _netFailStreak = 0;
const RECOVER_AFTER_FAILS = 3;
const RECOVER_COOLDOWN_MS = 60_000;
let _autoRecoverUntil = 0;

let _pollingActive = false;
let _hbFailures = 0;
let _lastBeatAt = 0;

function readStorage() {
  return new Promise((resolve) => {
    if (!chrome.storage || !chrome.storage.sync) {
      resolve({ engineUrl: '', directory: '', remoteEnabled: false, pinnedToken: '' });
      return;
    }
    chrome.storage.sync.get(
      {
        [STORAGE_KEY_ENGINE_URL]: '',
        [STORAGE_KEY_DIRECTORY]: '',
        [STORAGE_KEY_REMOTE_ENABLED]: false,
        [STORAGE_KEY_PINNED_TOKEN]: '',
        [STORAGE_KEY_LAST_PORT]: 0,
      },
      (values) => {
        resolve({
          engineUrl: values[STORAGE_KEY_ENGINE_URL] || '',
          directory: values[STORAGE_KEY_DIRECTORY] || '',
          remoteEnabled: Boolean(values[STORAGE_KEY_REMOTE_ENABLED]),
          pinnedToken: values[STORAGE_KEY_PINNED_TOKEN] || '',
          lastPort: Number(values[STORAGE_KEY_LAST_PORT]) || 0,
        });
      }
    );
  });
}

function saveKey(key, value) {
  try {
    if (chrome.storage && chrome.storage.sync) {
      chrome.storage.sync.set({ [key]: value }, () => undefined);
    }
  } catch (_) {
  }
}

function errorMessage(err) {
  if (err && (err.name === 'TimeoutError' || err.name === 'AbortError')) {
    return 'Failed to fetch (timeout)';
  }
  return String((err && err.message) || err || 'unknown error');
}

function withToken(base, pinnedToken) {
  try {
    const url = new URL(base);
    if (!url.searchParams.get('token') && pinnedToken) {
      url.searchParams.set('token', pinnedToken);
    }
    return url.toString();
  } catch (_) {
    return base;
  }
}

async function engineFetch(base, path, init, pinnedToken) {
  const url = withToken(buildEngineUrl(base, path), pinnedToken || '');
  const res = await fetch(url, {
    signal: AbortSignal.timeout(20_000),
    ...(init || {}),
  });
  if (!res.ok) {
    const err = new Error(`HTTP ${res.status} ${res.statusText}`.trim());
    err.status = res.status;
    throw err;
  }
  return res.json().catch(() => null);
}

async function handleTestConnection(payload) {
  const { engineUrl, directory, pinnedToken } = payload || {};
  const base = String(engineUrl || '').trim() || 'http://127.0.0.1:8787';
  try {
    const body = await engineFetch(
      base,
      '/config?directory=' + encodeURIComponent(directory || ''),
      {},
      pinnedToken || ''
    );
    const model = (body && body.config && body.config.model) || '';
    return { ok: true, model };
  } catch (err) {
    return { ok: false, error: errorMessage(err) };
  }
}

async function handleRemoteStatus(payload) {
  const { engineUrl, pinnedToken } = payload || {};
  const stored = await readStorage();
  const base =
    String(engineUrl || '').trim() ||
    String(stored.engineUrl || '').trim() ||
    'http://127.0.0.1:8787';
  const token = pinnedToken || stored.pinnedToken || '';
  try {
    const status = await engineFetch(
      base,
      '/browser/remote/status?session_id=extension',
      {},
      token
    );
    return { ok: true, status };
  } catch (err) {
    return { ok: false, error: errorMessage(err) };
  }
}

async function handleAsk(payload) {
  const { question, directory, engineUrl, screenshot } = payload || {};
  const stored = await readStorage();
  const base =
    String(engineUrl || '').trim() ||
    String(stored.engineUrl || '').trim() ||
    'http://127.0.0.1:8787';
  const dir = String(directory || '').trim() || String(stored.directory || '').trim();
  const token = stored.pinnedToken || '';
  if (!question || !String(question).trim()) {
    return { ok: false, error: 'Empty question.' };
  }
  if (!dir) {
    return { ok: false, error: 'Working directory is not set (Options).' };
  }

  try {
    const created = await engineFetch(
      base,
      '/session',
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ directory: dir }),
      },
      token
    );
    const sessionID = created && created.sessionID;
    if (!sessionID) {
      return { ok: false, error: 'Engine did not return a sessionID.' };
    }

    const body = { message: String(question) };
    if (screenshot) {
      try {
        const dataUrl = await callApi(chrome.tabs.captureVisibleTab, null, { format: 'png' });
        const data = String(dataUrl || '').split(',')[1];
        if (data) body.images = [{ media_type: 'image/png', data }];
      } catch (_) {
      }
    }

    await engineFetch(
      base,
      `/session/${sessionID}/prompt`,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      },
      token
    );

    const deadline = Date.now() + 180_000;
    let running = true;
    while (running && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 700));
      const meta = await engineFetch(base, `/session/${sessionID}`, {}, token);
      running = Boolean(meta && meta.running);
    }
    if (running) {
      return {
        ok: false,
        sessionID,
        error:
          'Timed out after 180 s — a permission ask may be waiting in the Bebok GUI.',
      };
    }

    const transcript = await engineFetch(
      base,
      `/session/${sessionID}/message`,
      {},
      token
    );
    const messages = (transcript && transcript.messages) || [];
    let answer = '';
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i];
      if (!message || message.role !== 'assistant') continue;
      const text = (message.parts || [])
        .filter((part) => part && part.type === 'text')
        .map((part) => part.text)
        .join('');
      if (text.trim()) {
        answer = text;
        break;
      }
    }
    return { ok: true, answer, sessionID };
  } catch (err) {
    return { ok: false, error: errorMessage(err) };
  }
}

const messageHandlers = {
  'bebok.ask': handleAsk,
  'bebok.testConnection': handleTestConnection,
  'bebok.searchLocal': handleSearchLocal,
  'bebok.remoteStatus': handleRemoteStatus,
  'bebok.discoveryStatus': handleDiscoveryStatus,
  'bebok.setEnginePort': handleSetEnginePort,
};

if (chrome.runtime && chrome.runtime.onMessage) {
  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    const handler = message && messageHandlers[message.type];
    if (!handler) return undefined;
    Promise.resolve()
      .then(() => handler(message))
      .then(sendResponse)
      .catch((err) => sendResponse({ ok: false, error: errorMessage(err) }));
    return true;
  });
}

function installContextMenu() {
  if (!chrome.contextMenus) return;
  try {
    chrome.contextMenus.removeAll(() => {
      chrome.contextMenus.create({
        id: 'bebok-ask-selection',
        title: 'Ask Bebok about selection',
        contexts: ['selection'],
      });
    });
  } catch (_) {
  }
}

if (chrome.runtime && chrome.runtime.onInstalled) {
  chrome.runtime.onInstalled.addListener(installContextMenu);
}
if (chrome.runtime && chrome.runtime.onStartup) {
  chrome.runtime.onStartup.addListener(installContextMenu);
}

if (chrome.contextMenus && chrome.contextMenus.onClicked) {
  chrome.contextMenus.onClicked.addListener((info, tab) => {
    if (info.menuItemId !== 'bebok-ask-selection') return;
    const pending = {
      text: info.selectionText || '',
      url: (tab && tab.url) || '',
      title: (tab && tab.title) || '',
    };
    if (chrome.storage) {
      const area = chrome.storage.session || chrome.storage.local;
      if (area) {
        area.set({ pendingSelection: pending }, () => {
          void chrome.runtime.lastError;
        });
      }
    }
    try {
      const api = actionApi();
      if (api && api.openPopup) {
        const opened = api.openPopup();
        if (opened && typeof opened.catch === 'function') opened.catch(() => {});
      }
    } catch (_) {
    }
  });
}

function applyRemotePilotingState(remoteEnabled) {
  _remoteEnabled = Boolean(remoteEnabled);
  if (remoteEnabled) {
    registerExtension();
    startHeartbeat();
    startPollingLoop();
    startKeepaliveAlarm();
  } else {
    stopHeartbeat();
    stopPollingLoop();
    stopKeepaliveAlarm();
  }
}

if (chrome.storage && chrome.storage.onChanged) {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area !== 'sync') return;
    if (STORAGE_KEY_ENGINE_URL in changes) {
      _engineUrl = changes[STORAGE_KEY_ENGINE_URL].newValue || '';
    }
    if (STORAGE_KEY_DIRECTORY in changes) {
      _directory = changes[STORAGE_KEY_DIRECTORY].newValue || '';
    }
    if (STORAGE_KEY_PINNED_TOKEN in changes) {
      _pinnedToken = changes[STORAGE_KEY_PINNED_TOKEN].newValue || '';
    }
    if (STORAGE_KEY_REMOTE_ENABLED in changes) {
      applyRemotePilotingState(Boolean(changes[STORAGE_KEY_REMOTE_ENABLED].newValue));
    }
  });
}

(async function initRemotePiloting() {
  try {
    const { engineUrl, directory, remoteEnabled, pinnedToken, lastPort } = await readStorage();
    _engineUrl = engineUrl;
    _directory = directory;
    _pinnedToken = pinnedToken || '';
    if (lastPort) _lastGoodPort = lastPort;
    if (remoteEnabled) {
      applyRemotePilotingState(true);
      maybeAutoRecover('startup');
    }
  } catch (_) {
  }
})();