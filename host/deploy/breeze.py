"""Run the Appgea Deploy recipes inside Breeze, the owner's WebView2 browser, where the platforms are logged in.

    python breeze.py launch                          start Breeze with a DevTools port on 127.0.0.1 only
    python breeze.py post <deploy.json> [--only youtube,x] [--publish] [--check]

Breeze has no extensions, so this speaks the DevTools protocol itself and offers the same commands as the
Chrome extension (open, verify, snap, click, type, upload, key, scroll, shot, mark, close). recipes.py runs
unchanged on top. The page-side code is read from background.js, so a fix there reaches both.
The port only exists while Breeze was started by `launch` (WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS), and only
before Breeze has loaded its first page: a Breeze that is already browsing keeps running without it.
The account lock and the publish guard work as in the extension: typing and uploads wait for `verify`, and a
final button is refused unless the call says publish.
"""
import base64
import json
import os
import re
import socket
import struct
import subprocess
import sys
import threading
import time
from urllib.request import Request, urlopen

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = int(os.environ.get('BREEZE_DEVTOOLS_PORT', '9333'))
BASE = f'http://127.0.0.1:{PORT}'
BREEZE = os.path.join(os.environ.get('LOCALAPPDATA', ''), 'Breeze', 'Desktop', 'Breeze.exe')
STATE = os.path.join(HERE, '.state', 'shots')

# The extension's page functions, read from its own source.
JS = open(os.path.join(HERE, 'background.js'), encoding='utf-8').read()


def js_fn(name):
    m = re.search(rf'^function {name}\(.*?^}}$', JS, re.S | re.M)
    if not m:
        raise SystemExit(f'breeze: {name} not found in background.js')
    return m.group(0)


PAGE = {n: js_fn(n) for n in ('pageSnapshot', 'pageFind', 'pageLabelAt', 'pageMark', 'pageText')}


def word(alts):
    return re.compile(rf'^({alts})(?!\w)', re.I)


FINAL = {
    'studio.youtube.com': word('publish|save|schedule|yayınla|yayımla|kaydet|planla'),
    'www.tiktok.com': word('post|post now|paylaş|yayınla|schedule|planla'),
    'www.instagram.com': word('share|paylaş|yayınla'),
    'business.facebook.com': word('publish|share|share now|yayınla|yayımla|paylaş|şimdi paylaş|schedule|planla'),
    'www.facebook.com': word('publish|post|share|share now|yayınla|yayımla|paylaş|şimdi paylaş|gönder|schedule|planla'),
    'x.com': word('post|post all|tweet|gönder|yayınla|paylaş|schedule|planla'),
}
ANY_FINAL = word('publish|post|post now|share|share now|save|schedule|tweet|yayınla|yayımla|paylaş|şimdi paylaş|gönder|kaydet|planla')
PLATFORM_HOSTS = {'youtube': ['studio.youtube.com', 'www.youtube.com'], 'facebook': ['business.facebook.com', 'www.facebook.com'],
                  'instagram': ['www.instagram.com'], 'tiktok': ['www.tiktok.com'], 'x': ['x.com']}
KEYS = {'Enter': 13, 'Escape': 27, 'Tab': 9, 'Backspace': 8, 'ArrowDown': 40, 'ArrowUp': 38, 'ArrowLeft': 37,
        'ArrowRight': 39, 'Space': 32}


def host_of(url):
    m = re.match(r'https?://([^/]+)', url or '')
    return m.group(1) if m else ''


def is_final(url, label):
    return bool((FINAL.get(host_of(url)) or ANY_FINAL).search(label or ''))


def accounts():
    for p in (os.path.join(HERE, 'accounts.json'),
              os.path.join(os.path.expanduser('~'), 'Desktop', 'proj', 'appgea_apps', 'bridge', 'abilities',
                           'chrome-extensions', 'appgea-deploy', 'accounts.json')):
        if os.path.isfile(p):
            return json.load(open(p, encoding='utf-8'))
    raise SystemExit('breeze: no accounts.json (copy accounts.example.json and set the account names)')


# ---------- a minimal WebSocket client: the DevTools protocol needs nothing more ----------
class Socket:
    def __init__(self, url):
        m = re.match(r'ws://([^:/]+):(\d+)(/.*)', url)
        self.s = socket.create_connection((m.group(1), int(m.group(2))), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall((f'GET {m.group(3)} HTTP/1.1\r\nHost: {m.group(1)}:{m.group(2)}\r\nUpgrade: websocket\r\n'
                        f'Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n').encode())
        head = b''
        while b'\r\n\r\n' not in head:
            chunk = self.s.recv(1)
            if not chunk:
                raise ConnectionError('websocket handshake failed')
            head += chunk
        if b' 101 ' not in head.split(b'\r\n')[0]:
            raise ConnectionError(head.decode(errors='replace')[:200])
        self.s.settimeout(None)
        self.lock = threading.Lock()

    def send(self, text):
        data = text.encode()
        n = len(data)
        head = bytes([0x81]) + (bytes([0x80 | n]) if n < 126 else bytes([0x80 | 126]) + struct.pack('>H', n)
                                if n < 65536 else bytes([0x80 | 127]) + struct.pack('>Q', n))
        mask = os.urandom(4)
        body = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        with self.lock:
            self.s.sendall(head + mask + body)

    def _exact(self, n):
        buf = b''
        while len(buf) < n:
            chunk = self.s.recv(n - len(buf))
            if not chunk:
                raise ConnectionError('websocket closed')
            buf += chunk
        return buf

    def recv(self):
        parts = []
        while True:
            b0, b1 = self._exact(2)
            n = b1 & 0x7F
            if n == 126:
                n = struct.unpack('>H', self._exact(2))[0]
            elif n == 127:
                n = struct.unpack('>Q', self._exact(8))[0]
            mask = self._exact(4) if b1 & 0x80 else None
            data = self._exact(n)
            if mask:
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            op = b0 & 0x0F
            if op == 8:
                raise ConnectionError('websocket closed')
            if op == 9:  # ping
                continue
            parts.append(data)
            if b0 & 0x80:
                return b''.join(parts).decode()


class Page:
    """One DevTools page target: requests by id, events kept for the waits."""

    def __init__(self, target):
        self.id = target['id']
        self.ws = Socket(target['webSocketDebuggerUrl'])
        self.n = 0
        self.waiting, self.chooser, self.loads = {}, None, 0
        self.verified = None
        threading.Thread(target=self._read, daemon=True).start()
        self.call('Page.enable')
        self.call('Runtime.enable')
        self.call('DOM.enable')
        self.call('Page.setInterceptFileChooserDialog', enabled=True)
        # Breeze opens these pages in small popups; the recipes were written against a 1400px window, and
        # TikTok drops its sidebar labels when narrow.
        self.call('Emulation.setDeviceMetricsOverride', width=1400, height=950, deviceScaleFactor=1, mobile=False)

    def _read(self):
        try:
            while True:
                msg = json.loads(self.ws.recv())
                if 'id' in msg and msg['id'] in self.waiting:
                    ev, box = self.waiting[msg['id']]
                    box.append(msg)
                    ev.set()
                elif msg.get('method') == 'Page.fileChooserOpened':
                    self.chooser = msg['params'].get('backendNodeId')
                elif msg.get('method') == 'Page.frameStartedLoading':
                    self.verified = None  # any page load locks the tab again, as in the extension
                    self.loads += 1
        except Exception:
            for ev, box in list(self.waiting.values()):
                box.append({'error': {'message': 'connection lost'}})
                ev.set()

    def call(self, method, timeout=60, **params):
        self.n += 1
        mid = self.n
        ev, box = threading.Event(), []
        self.waiting[mid] = (ev, box)
        self.ws.send(json.dumps({'id': mid, 'method': method, 'params': params}))
        if not ev.wait(timeout):
            del self.waiting[mid]
            raise TimeoutError(method)
        del self.waiting[mid]
        msg = box[0]
        if 'error' in msg:
            raise RuntimeError(f"{method}: {msg['error'].get('message')}")
        return msg.get('result', {})

    def run(self, fn, *args):
        expr = f"({PAGE[fn]})({', '.join(json.dumps(a) for a in args)})"
        r = self.call('Runtime.evaluate', expression=expr, returnByValue=True, awaitPromise=True)
        if r.get('exceptionDetails'):
            raise RuntimeError(f"{fn}: {r['exceptionDetails'].get('text')}")
        return r.get('result', {}).get('value')

    def url(self):
        return self.call('Runtime.evaluate', expression='location.href', returnByValue=True)['result'].get('value', '')

    def settle(self):
        for _ in range(20):
            state = self.call('Runtime.evaluate', expression='document.readyState', returnByValue=True)
            if state['result'].get('value') == 'complete':
                break
            time.sleep(0.5)
        time.sleep(1.2)

    def mouse(self, x, y):
        for t in ('mouseMoved', 'mousePressed', 'mouseReleased'):
            self.call('Input.dispatchMouseEvent', type=t, x=x, y=y, button='left', clickCount=1)

    def key(self, k, modifiers=0, text=None):
        code = KEYS.get(k) or ord(k.upper()[0])
        down = dict(type='keyDown', key=k, code=k if len(k) > 1 else 'Key' + k.upper(), windowsVirtualKeyCode=code,
                    modifiers=modifiers)
        if text:
            down['text'] = text
        self.call('Input.dispatchKeyEvent', **down)
        self.call('Input.dispatchKeyEvent', type='keyUp', key=k, code=down['code'], windowsVirtualKeyCode=code,
                  modifiers=modifiers)


pages, lock = {}, threading.Lock()


def targets():
    return json.load(urlopen(f'{BASE}/json/list', timeout=5))


def cmd(op, **c):
    """The extension's command set, over DevTools. Returns dicts shaped like the extension's replies."""
    try:
        if op == 'open':
            t = json.load(urlopen(Request(f"{BASE}/json/new?{c['url']}", method='PUT'), timeout=30))
            with lock:
                pages[t['id']] = Page(t)
            p = pages[t['id']]
            time.sleep(2)
            p.settle()
            return {'tab': t['id']}
        if op == 'tabs':
            return {'tabs': [{'tab': t['id'], 'url': t['url'], 'title': t['title']} for t in targets()
                             if t['type'] == 'page']}
        tab = c['tab']
        if tab not in pages:
            t = next((t for t in targets() if t['id'] == tab), None)
            if not t:
                return {'error': f'no tab {tab}'}
            pages[tab] = Page(t)
        p = pages[tab]
        if op == 'close':
            urlopen(f'{BASE}/json/close/{tab}', timeout=10)
            pages.pop(tab, None)
            return {'ok': True}
        try:  # uploads froze in background Chrome windows (2026-11-06); keep every page active
            p.call('Page.setWebLifecycleState', state='active')
        except Exception:
            pass
        try:
            p.call('Emulation.setFocusEmulationEnabled', enabled=True)
        except Exception:
            pass
        p.settle()
        if op == 'verify':
            want = accounts().get(c['platform'], [])
            if not want:
                return {'error': f"no {c['platform']} account in accounts.json"}
            host = host_of(p.url())
            if host not in PLATFORM_HOSTS.get(c['platform'], []):
                return {'error': f"tab is on {host}, not {c['platform']}"}
            norm = lambda s: s.replace('I', 'ı').replace('İ', 'i').lower().replace('\n', ' ')  # noqa: E731
            text = re.sub(r'\s+', ' ', norm(p.run('pageText') or ''))
            hit = next((n for n in want if re.sub(r'\s+', ' ', norm(n)) in text), None)
            wrong = next((n for n in accounts().get('_never', []) if re.sub(r'\s+', ' ', norm(n)) in text), None)
            if not hit:
                return {'error': f'account not confirmed: none of {want} is on the page. Switch account first.'}
            if wrong:
                return {'error': f'"{wrong}" is on the page (accounts.json _never). Switch account first.'}
            p.verified = c['platform']
            return {'ok': True, 'account': hit}
        if op in ('upload', 'type') and not p.verified:
            return {'error': 'locked: run verify <tab> <platform> first. Uploads and typing need a confirmed account.'}
        if op == 'snap':
            s = p.run('pageSnapshot')
            if p.chooser:
                s['elements'] = 'A file picker is waiting: upload with el 0.\n' + s['elements']
            return s
        if op == 'shot':
            data = p.call('Page.captureScreenshot', format='jpeg', quality=60)['data']
            os.makedirs(STATE, exist_ok=True)
            path = os.path.join(STATE, f'{time.strftime("%Y%m%d-%H%M%S")}-{tab[:6]}.jpg')
            open(path, 'wb').write(base64.b64decode(data))
            return {'path': path}
        if op == 'key':
            p.key(c['key'], text='\r' if c['key'] == 'Enter' else None)
            return {'ok': True}
        if op == 'scroll':
            p.call('Input.dispatchMouseEvent', type='mouseWheel', x=600, y=450, deltaX=0, deltaY=c.get('dy', 600))
            return {'ok': True}
        if op == 'upload' and c.get('el') == 0:
            if not p.chooser:
                return {'error': 'no file picker is waiting'}
            p.call('DOM.setFileInputFiles', files=[c['path']], backendNodeId=p.chooser)
            p.chooser = None
            return {'ok': True}
        if op == 'mark':
            p.run('pageMark', c['el'])
            return {'ok': True}
        if op == 'clickxy':
            label = p.run('pageLabelAt', c['x'], c['y'])
            if is_final(p.url(), label) and not c.get('publish'):
                return {'error': f'refused: "{label}" at that point is the publish button.'}
            p.mouse(c['x'], c['y'])
            return {'ok': True, 'clicked': label}
        el = p.run('pageFind', c['el'])
        if not el:
            return {'error': f"element {c['el']} not found: snapshot again"}
        if op == 'click':
            if is_final(p.url(), el['label']) and not c.get('publish'):
                p.run('pageMark', c['el'])
                return {'error': f'refused: "{el["label"]}" is the publish button. It is outlined red for the human.'}
            p.mouse(el['x'], el['y'])
            return {'ok': True, 'clicked': el['label']}
        if op == 'type':
            p.mouse(el['x'], el['y'])
            time.sleep(0.15)
            p.key('a', modifiers=2)
            p.key('Backspace')
            lines = (c.get('text') or '').split('\n')
            for i, ln in enumerate(lines):
                if ln:
                    p.call('Input.insertText', text=ln)
                if i < len(lines) - 1:
                    p.key('Enter', modifiers=8, text='\r')
            return {'ok': True}
        if op == 'upload':
            expr = ('(() => { const f = (r) => { const e = r.querySelector(\'[data-appgea-id="%s"]\'); if (e) return e;'
                    ' for (const h of r.querySelectorAll("*")) { if (h.shadowRoot) { const x = f(h.shadowRoot); if (x) return x; }'
                    ' if (h.tagName === "IFRAME") { try { if (h.contentDocument) { const x = f(h.contentDocument); if (x) return x; } } catch (e) {} } }'
                    ' return null; }; return f(document); })()' % c['el'])
            obj = p.call('Runtime.evaluate', expression=expr)['result']
            if not obj.get('objectId'):
                return {'error': 'file input not found'}
            p.call('DOM.setFileInputFiles', files=[c['path']], objectId=obj['objectId'])
            return {'ok': True}
        return {'error': f'unknown op {op}'}
    except Exception as e:
        return {'error': f'{type(e).__name__}: {e}'}


def launch():
    try:
        urlopen(f'{BASE}/json/version', timeout=2)
        print(f'breeze: DevTools already on {BASE}')
        return
    except OSError:
        pass
    env = dict(os.environ, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=f'--remote-debugging-address=127.0.0.1 --remote-debugging-port={PORT}')
    subprocess.Popen([BREEZE], env=env, creationflags=0x00000008 | 0x00000200)
    print('breeze: started. The port opens with its first page: open any site in that window.')


if __name__ == '__main__':
    sys.dont_write_bytecode = True  # Chrome refuses to load this folder with a __pycache__ in it
    for st in (sys.stdout, sys.stderr):
        st.reconfigure(encoding='utf-8')
    a = sys.argv[1:]
    if not a or a[0] == 'launch':
        launch()
    elif a[0] == 'post':
        import recipes
        job = json.load(open(a[1], encoding='utf-8'))
        only = next((x.split('=', 1)[1] if '=' in x else a[a.index(x) + 1] for x in a if x.startswith('--only')), None)
        only = only.split(',') if only else None
        from appgea_deploy import START
        if '--check' in a:
            res = recipes.check(cmd, START, only or list(job['tasks']))
        else:
            res = recipes.post(cmd, START, job, publish='--publish' in a, only=only)
        print(json.dumps(res, ensure_ascii=False, indent=1))
    else:
        print(cmd(a[0], **json.loads(a[1]) if len(a) > 1 else {}))
