const { loadEntry } = require('./entry_scripts');
const { failurePlan } = require('./helpers/failures');
// Mocked regression tests for wps-slides-addin (WPS Presentation).
// Run via: npm test --prefix tests/wps. No WPS process is controlled by this test.
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const { DOMParser, XMLSerializer } = require('@xmldom/xmldom');

const ADDIN = path.join(__dirname, '../../addins/wps-slides');
const MATHTYPE_READY = {
  status: 'ready', session_id: 's1', target_mode: 'mathtype', mathml: '<math><mi>x</mi></math>', latex: 'x',
  emf_path: '/tmp/eqntide-previews-1000/eqntide_snippet_a.emf', png_path: '/tmp/eqntide-previews-1000/eqntide_snippet_a.png',
  width_pt: 30, height_pt: 18, depth_pt: 4, font_pt: 18
};
const OMML_READY = {
  status: 'ready', session_id: 's1', target_mode: 'omml', mathml: '<math><mi>y</mi></math>', latex: 'y',
  omml: '<m:oMath/>', pptx_path: '/tmp/eqntide-previews-1000/eqntide_snippet_a.pptx', font_pt: 18
};

// ---------------------------------------------------------------------------
// Mock WPS Presentation object model
// ---------------------------------------------------------------------------

function makeHost(env) {
  const host = { slides: [], selection: { Type: 0 }, clip: null, nextShapeId: 1 };
  const noActions = { Item() { return { Action: 0, SoundEffect: { Type: 0 } }; } };
  function defaultFont(shape) {
    return { Name: 'Arial', NameAscii: 'Arial', NameComplexScript: 'Arial', NameFarEast: 'Arial', NameOther: 'Arial',
      Size: shape.fontSize, Bold: 0, Italic: 0, Underline: 0, Shadow: 0, Emboss: 0, BaselineOffset: 0,
      color: { Type: 1, RGB: 0, SchemeColor: 0 } };
  }
  function ensureFonts(shape) {
    while (shape.fonts.length < shape.text.length) shape.fonts.push(defaultFont(shape));
    shape.fonts.length = shape.text.length;
  }
  function replaceText(shape, start, finish, value) {
    ensureFonts(shape);
    const inherited = shape.fonts[start] || shape.fonts[start - 1] || defaultFont(shape);
    shape.fonts.splice(start, finish - start, ...Array.from({ length: value.length }, () => JSON.parse(JSON.stringify(inherited))));
    shape.text = shape.text.slice(0, start) + value + shape.text.slice(finish);
  }
  function fontRange(shape, start, finish) {
    return new Proxy({}, {
      get(_target, name) {
        ensureFonts(shape);
        const selected = shape.fonts.slice(start, finish());
        if (name === 'Color') return new Proxy({}, {
          get(_color, property) { return selected[0]?.color[property] ?? defaultFont(shape).color[property]; },
          set(_color, property, value) {
            for (const font of selected) {
              font.color[property] = value;
              if (property === 'RGB') font.color.Type = 1;
              if (property === 'SchemeColor') font.color.Type = 2;
            }
            return true;
          }
        });
        const values = selected.map(font => font[name]);
        return new Set(values).size > 1 ? 9999999 : (values[0] ?? defaultFont(shape)[name]);
      },
      set(_target, name, value) {
        ensureFonts(shape);
        for (let index = start; index < finish(); index++) shape.fonts[index][name] = value;
        if (name === 'Size' && start === 0 && finish() === shape.text.length) shape.fontSize = value;
        return true;
      }
    });
  }

  function textRange(shape, start0 = 0, length = null) {
    const range = {
      get Start() { return start0 + 1; },
      get Length() { return length === null ? shape.text.length : length; },
      get Text() { return length === null ? shape.text : shape.text.substr(start0, length); },
      set Text(value) {
        env.faults.run('Text', () => replaceText(shape, start0, start0 + this.Length, value));
      },
      Characters(from, count) { return textRange(shape, (length === null ? 0 : start0) + from - 1, count); },
      Delete() { env.faults.run('text.Delete', () => { replaceText(shape, start0, start0 + this.Length, ''); length = 0; }); },
      InsertBefore(text) { env.faults.run('text.Insert', () => replaceText(shape, start0, start0, text)); },
      InsertAfter(text) {
        if (text === '') return this; // WPP returns the original range.
        const end = start0 + this.Length;
        env.faults.run('text.Insert', () => replaceText(shape, end, end, text));
        return textRange(shape, end, text.length);
      },
      BoundLeft: shape.Left + 10 + start0,
      BoundTop: shape.Top + 5,
      BoundWidth: length === 0 ? 0 : 20,
      BoundHeight: 12,
      Font: fontRange(shape, start0, () => length === null ? shape.text.length : start0 + length),
      ParagraphFormat: {
        Bullet: {
          get Type() { return shape.bulletType || 0; },
          set Type(val) { shape.bulletType = val; },
          get Visible() { return shape.bulletVisible || 0; },
          set Visible(val) { shape.bulletVisible = val; }
        }
      },
      ActionSettings: noActions,
      Select() { host.selectedText = this; },
      Copy() { host.clip = { text: this.Text, mathZones: shape.mathZones }; },
      Parent: null
    };
    Object.defineProperty(range, 'Parent', { get() { return shape.TextFrame; } });
    if (env.inline !== 'absent') {
      range.Paste = function () {
        if (env.inline === 'throws') throw new Error('math paste unsupported');
        const at = start0;
        const replaced = length === null ? shape.text.length : length;
        const inserted = env.inline === 'literal' ? env.clipboard[0].value : '\uFFFC';
        const base = length === null ? 0 : at;
        shape.text = shape.text.slice(0, base) + inserted + shape.text.slice(base + replaced);
        if (env.inline === 'works' || env.inline === 'no-clipboard') shape.mathZones++;
        env.pasted.push(shape);
        return this;
      };
    }
    return range;
  }

  function addShape(slide, kind, left, top, width, height) {
    const tags = new Map();
    const shape = {
      kind, Id: host.nextShapeId++, Type: kind === 'picture' ? 13 : 17,
      Left: left, Top: top, Width: width, Height: height, AlternativeText: '', Name: '',
      Rotation: 0, HorizontalFlip: 0, VerticalFlip: 0, ActionSettings: noActions,
      get ZOrderPosition() { return slide.list.indexOf(shape) + 1; },
      ZOrder(command) {
        const position = slide.list.indexOf(shape);
        slide.list.splice(position, 1);
        slide.list.splice(command === 3 ? Math.max(0, position - 1) : Math.min(slide.list.length, position + 1), 0, shape);
      },
      Flip(direction) { this[direction === 0 ? 'HorizontalFlip' : 'VerticalFlip'] = -1; },
      text: '', fonts: [], fontSize: 18, mathZones: 0, Parent: slide, HasTextFrame: kind !== 'picture',
      Tags: { Add(key, value) { tags.set(key, value); }, Item(key) { return tags.get(key) || ''; } },
      Delete() { env.faults.run('shape.Delete', () => { const position = slide.list.indexOf(shape); if (position >= 0) slide.list.splice(position, 1); }); },
      Select() { host.selected = shape; },
      Copy() { host.clip = shape; }
    };
    shape.tagMap = tags;
    shape.TextFrame = {
      Parent: shape,
      get HasText() { return shape.text ? -1 : 0; },
      WordWrap: true,
      get TextRange() { return textRange(shape); }
    };
    const advancedFont = {
      Fill: { Type: 1, Transparency: 0 }, Line: { Visible: 0 }, Glow: { Radius: 0 },
      Reflection: { Type: 0 }, Shadow: { Visible: 0 }, SoftEdgeFormat: 0, UnderlineStyle: 0,
      Allcaps: 0, Smallcaps: 0, Caps: 0, DoubleStrikeThrough: 0, Strike: 0, StrikeThrough: 0,
      Equalize: 0, Kerning: 0, Spacing: 0, Subscript: 0, Superscript: 0
    };
    shape.TextFrame2 = { ThreeD: { Visible: 0 }, TextRange: { Characters() { return { Font: advancedFont }; } } };
    slide.list.push(shape);
    return shape;
  }

  function addSlide(position) {
    const slide = { list: [], SlideID: host.slides.length + 1, TimeLine: { MainSequence: { Count: 0 }, InteractiveSequences: { Count: 0 } } };
    slide.Shapes = {
      get Count() { return slide.list.length; },
      Item(index) { return slide.list[index - 1]; },
      AddPicture(file, link, save, left, top, width, height) {
        env.pictureCalls.push({ file, link, save, left, top, width, height });
        if (env.rejectEmf && file.endsWith('.emf')) throw new Error('EMF rejected by host');
        return env.faults.run('AddPicture', () => addShape(slide, 'picture', left, top, width, height));
      },
      AddTextbox(orientation, left, top, width, height) {
        return env.faults.run('AddTextbox', () => addShape(slide, 'textbox', left, top, width, height));
      },
      Paste() {
        const source = host.clip;
        const copy = addShape(slide, source.kind, 0, 0, source.Width, source.Height);
        copy.text = source.text;
        copy.mathZones = source.mathZones;
        return { Count: 1, Item() { return copy; } };
      }
    };
    Object.defineProperty(slide, 'SlideIndex', { get() { return host.slides.indexOf(slide) + 1; } });
    slide.Delete = function () { host.slides.splice(host.slides.indexOf(slide), 1); env.slidesDeleted++; };
    if (position === undefined) host.slides.push(slide);
    else host.slides.splice(position, 0, slide);
    return slide;
  }

  host.addSlide = addSlide;
  host.addShape = addShape;
  host.textRange = textRange;
  host.main = addSlide();
  host.currentSlide = host.main;
  const presentation = {
    PageSetup: { SlideWidth: 960, SlideHeight: 540 },
    Slides: {
      get Count() { return host.slides.length; },
      Item(index) { return host.slides[index - 1]; },
      InsertFromFile(file, index) {
        env.insertedFiles.push(file);
        if (env.failInsertFromFile) throw new Error('InsertFromFile unsupported');
        const slide = addSlide(index);
        const box = addShape(slide, 'textbox', 100, 100, 200, 40);
        box.text = env.snippetText ? env.snippetText[file] : '\uFFFC';
        box.mathZones = 1;
        return 1;
      }
    }
  };
  host.app = {
    ActivePresentation: presentation,
    ActiveWindow: {
      get Selection() { return host.selection; },
      View: { get Slide() { return host.currentSlide; }, GotoSlide(index) { host.currentSlide = host.slides[index - 1]; } }
    }
  };
  host.shapeSelection = shapes => ({ Type: 2, ShapeRange: { Count: shapes.length, Item: index => shapes[index - 1] } });
  host.textSelection = (shape, start, length) => ({
    Type: 3, TextRange: textRange(shape, start, length), ShapeRange: { Count: 1, Item: () => shape }
  });
  return host;
}

// ---------------------------------------------------------------------------
// Mock bridge + controller context
// ---------------------------------------------------------------------------

function makeEnv(options = {}) {
  const env = Object.assign({
    target: 'mathtype', inline: 'works', requests: [], timers: [], pasted: [], clipboard: [], removed: [], alerts: [],
    pictureCalls: [], insertedFiles: [], slidesDeleted: 0, pending: 0, health: 200, waitData: MATHTYPE_READY,
    rejectEmf: false, failInsertFromFile: false, clickedUris: [], shellExecuted: [], faults: failurePlan()
  }, options);
  env.analyzeLatex = env.analyzeLatex || function (body) {
    const text = String((body && body.text) || '');
    const maxLen = typeof body.max_match_len === 'number' ? body.max_match_len : 2000;
    const regex = /(\$\$[\s\S]*?\$\$)|(\\\[[\s\S]*?\\\])|(\\\([^\r\n\u0007]*?\\\))|(\$(?:\\[^\r\n]|[^\\$\r\n])+?\$)/g;
    const matches = [];
    let found;
    while ((found = regex.exec(text)) !== null) {
      const raw = found[0];
      let slashes = 0;
      let idx = found.index;
      while (idx > 0 && text.charAt(--idx) === '\\') slashes++;
      if (raw[0] === '$' && slashes % 2 === 1) {
        regex.lastIndex = found.index + 1;
        continue;
      }
      if (raw.length > maxLen || /[\u0001\u0007\uFFFC]/.test(raw)) continue;
      let delimiter = '$';
      let inner = raw.slice(1, -1).trim();
      if (raw.startsWith('$$')) { delimiter = '$$'; inner = raw.slice(2, -2).trim(); }
      else if (raw.startsWith('\\[')) { delimiter = '\\['; inner = raw.slice(2, -2).trim(); }
      else if (raw.startsWith('\\(')) { delimiter = '\\('; inner = raw.slice(2, -2).trim(); }
      if (!inner) continue;
      matches.push({ utf16_start: found.index, utf16_end: found.index + raw.length, raw, latex: inner, delimiter });
    }
    let enclosing_index = null;
    if (typeof body.caret_utf16 === 'number') {
      const pos = body.caret_utf16;
      const foundIdx = matches.findIndex(item => pos >= item.utf16_start && pos <= item.utf16_end);
      if (foundIdx >= 0) enclosing_index = foundIdx;
    }
    return { status: 200, json: { status: 'ok', matches, enclosing_index, is_bare_latex: false } };
  };
  env.route = env.route || function (method, url, body) {
    const pathName = url.replace('http://127.0.0.1:17890', '').split('?')[0];
    if (method === 'GET' && pathName === '/health') return { status: env.health, json: { status: 'ok' } };
    if (method === 'GET' && pathName === '/target') return { status: 200, json: { status: 'ok', target_mode: env.target } };
    if (method === 'POST' && pathName === '/analyze/latex') return env.analyzeLatex(body || {});
    if (method === 'POST' && pathName === '/diagnostics/client-error') return { status: 200, json: { status: 'ok' } };
    if (method === 'POST' && pathName === '/session/open') {
      return { status: 200, json: { status: 'opened', session_id: 's1', mathml: body.format === 'mathml' ? body.data : '<math/>', latex: body.format === 'latex' ? body.data : undefined } };
    }
    if (method === 'GET' && pathName === '/session/s1/wait') return { status: 200, json: env.waitData };
    if (method === 'POST' && pathName === '/convert/snippet') return env.snippet(body);
    if (method === 'POST' && pathName === '/convert/snippets') {
      const items = (body && Array.isArray(body.items)) ? body.items : [];
      let converted = 0;
      let skipped = 0;
      let errors = 0;
      const results = items.map((item, idx) => {
        const reply = env.snippet(item);
        const id = item.id !== undefined ? String(item.id) : String(idx);
        if (reply.status === 200) {
          converted++;
          return Object.assign({}, reply.json, { id, ok: true, status: 200 });
        }
        if (reply.status === 422) skipped++;
        else errors++;
        return { id, ok: false, status: reply.status, error: (reply.json && reply.json.error) || 'error' };
      });
      return {
        status: 200,
        json: { status: 'ok', action_id: body.action_id, summary: { found: items.length, converted, skipped, errors }, results }
      };
    }
    return { status: 200, json: {} };
  };
  env.snippet = env.snippet || function (body) {
    body = Object.assign({ data: '' }, body);
    if (body.data.includes('BAD')) return { status: 422, json: { status: 'error', error: 'unsupported command' } };
    const latex = body.data.replace(/^\$+|\$+$/g, '');
    if (body.to === 'latex') return { status: 200, json: { status: 'ok', result: 'x^2' } };
    const common = { status: 'ok', result: '', mathml: '<math><mi>' + latex + '</mi></math>', latex };
    if (body.to === 'picture') {
      return { status: 200, json: Object.assign(common, {
        emf_path: '/tmp/eqntide-previews-1000/eqntide_snippet_' + latex + '.emf', png_path: '/tmp/eqntide-previews-1000/eqntide_snippet_' + latex + '.png',
        width_pt: 40, height_pt: 20, depth_pt: 5 }) };
    }
    return { status: 200, json: Object.assign(common, { pptx_path: '/tmp/eqntide-previews-1000/eqntide_snippet_' + latex + '.pptx' }) };
  };
  return env;
}

function setup(options = {}) {
  const env = makeEnv(options);
  const host = makeHost(env);
  class MockXhr {
    open(method, url) { this.method = method; this.url = url; this.headers = {}; }
    setRequestHeader(key, value) { this.headers[key] = value; }
    abort() { this.aborted = true; }
    send(payload) {
      let body = null;
      try { body = payload ? JSON.parse(payload) : null; } catch (_) { body = null; }
      env.requests.push({ method: this.method, url: this.url, headers: this.headers, body });
      env.pending++;
      Promise.resolve().then(() => {
        env.pending--;
        if (this.aborted) return;
        const reply = env.route(this.method, this.url, body);
        this.status = reply.status;
        this.responseText = JSON.stringify(reply.json);
        this.readyState = 4;
        if (this.onreadystatechange) this.onreadystatechange();
      });
    }
  }
  const context = vm.createContext({
    console: { log() {}, warn() {}, error() {} },
    XMLHttpRequest: MockXhr, DOMParser, XMLSerializer,
    setTimeout(fn) { env.timers.push(fn); return env.timers.length; },
    clearTimeout() {},
    setInterval() { return 1; },
    clearInterval() {},
    alert(message) { env.alerts.push(String(message)); },
    window: { EQNTIDE_BRIDGE_TOKEN: 'secret-token-value' },
    document: {
      createElement() { return { style: {}, click() { env.clickedUris.push(this.href); } }; },
      body: { appendChild() {}, removeChild() {} }
    },
    wps: {
      WppApplication() { return host.app; },
      FileSystem: { RemoveFile(file) { env.removed.push(file); } },
      OAAssist: { ShellExecute(program, args) { env.shellExecuted.push([program, args]); } }
    }
  });
  if (env.inline !== 'no-clipboard') {
    context.wps.Clipboard = { SetData(format, value) { env.clipboard.push({ format, value }); } };
  }
  loadEntry(context, ADDIN);
  context.wpsLog = () => {};
  return { c: context, env, host };
}

async function settle(env) {
  for (let i = 0; i < 12; i++) {
    await new Promise(resolve => setImmediate(resolve));
    while (env.pending > 0) await new Promise(resolve => setImmediate(resolve));
  }
}

function flushTimers(env) {
  const batch = env.timers.splice(0);
  batch.forEach(fn => fn());
}

function tagEquation(host, shape, meta) {
  const alt = '\n[eqntide-meta]' + JSON.stringify({ mode: meta.mode, mathml: meta.mathml, latex: meta.latex, font_pt: 18 });
  shape.AlternativeText = 'EqnTide equation' + alt;
  shape.Tags.Add('EQNTIDE_MODE', meta.mode);
  shape.Tags.Add('EQNTIDE_MATHML', meta.mathml);
  shape.Tags.Add('EQNTIDE_LATEX', meta.latex);
  return shape;
}

function requestsTo(env, method, pathName) {
  return env.requests.filter(request => request.method === method && request.url.includes(pathName));
}

const tests = [];
function test(name, fn) { tests.push([name, fn]); }

// ---------------------------------------------------------------------------
// Static assets: ribbon.xml, GetImage, token header
// ---------------------------------------------------------------------------

function setupEquationTab(useAppEvents = false) {
  const state = setup();
  const { c: context, host } = state;
  const jobs = new Map();
  const listeners = [];
  const activations = [];
  let timerId = 0;
  let now = 0;
  context.setTimeout = (callback, delay = 0) => {
    jobs.set(++timerId, { callback, at: now + delay });
    return timerId;
  };
  context.clearTimeout = id => jobs.delete(id);
  const eventApi = { AddApiEventListener(name, callback) { listeners.push({ name, callback }); } };
  if (useAppEvents) host.app.ApiEvent = eventApi;
  else context.wps.ApiEvent = eventApi;
  host.app.ActivePresentation.FullName = '/sample.pptx';
  const ribbon = { ActivateTab(id) { activations.push(id); } };
  context.OnAddinLoad(ribbon);
  Object.assign(state, {
    ribbon, activations, listeners,
    select(shapes) {
      host.selection = host.shapeSelection(shapes);
      listeners[0].callback(host.selection);
    },
    advance(milliseconds) {
      const end = now + milliseconds;
      while (jobs.size) {
        const [id, job] = [...jobs.entries()].sort((left, right) => left[1].at - right[1].at)[0];
        if (job.at > end) break;
        jobs.delete(id);
        now = job.at;
        job.callback();
      }
      now = end;
    },
    flush() {
      if (jobs.size) state.advance(Math.max(...[...jobs.values()].map(job => job.at)) - now);
    }
  });
  return state;
}

for (const kind of ['tags', 'alt', 'ole']) {
  test('selecting ' + kind + ' equation preserves the active Ribbon tab without calling EditEquation', () => {
    const state = setupEquationTab();
    const { host } = state;
    const shape = host.addShape(host.main, 'picture', 0, 0, 30, 20);
    shape.Id = 7;
    if (kind === 'tags') tagEquation(host, shape, { mode: 'mathtype', mathml: '<math/>', latex: 'x' });
    if (kind === 'alt') shape.AlternativeText = 'EqnTide equation';
    if (kind === 'ole') shape.OLEFormat = { ProgID: 'Equation.DSMT4' };
    state.select([shape]);
    state.flush();
    state.select([shape]);
    state.flush();
    assert.deepEqual(state.activations, [], 'selection must not switch Ribbon focus to TabEqnTide');
    assert.deepEqual(state.env.clipboard, []);
    assert.equal(state.env.requests.length, 0, 'selection never calls the bridge or launches EditEquation');
  });
}

test('ordinary pictures, multiple shapes, and text selections keep their current tab', () => {
  const state = setupEquationTab();
  const { host } = state;
  const picture = host.addShape(host.main, 'picture', 0, 0, 30, 20);
  const equation = tagEquation(host, host.addShape(host.main, 'picture', 0, 0, 30, 20), { mode: 'mathtype', mathml: '<math/>' });
  for (const shapes of [[picture], [equation, picture], []]) {
    state.select(shapes);
    state.flush();
  }
  host.selection = host.textSelection(equation, 0, 0);
  state.listeners[0].callback(host.selection);
  state.flush();
  assert.deepEqual(state.activations, []);
});

test('selection listeners register once with app API fallback and tolerate unsupported hosts', () => {
  const state = setupEquationTab(true);
  state.c.OnAddinLoad(state.ribbon);
  assert.deepEqual(state.listeners.map(listener => listener.name),
    ['WindowSelectionChange', 'WindowActivate', 'WindowDeactivate', 'PresentationOpen', 'PresentationClose']);
  const shape = tagEquation(state.host, state.host.addShape(state.host.main, 'picture', 0, 0, 30, 20), { mode: 'mathtype', mathml: '<math/>' });
  delete state.ribbon.ActivateTab;
  state.select([shape]);
  assert.doesNotThrow(state.flush);
  assert.deepEqual(state.activations, []);
  const unsupported = setup();
  assert.doesNotThrow(() => unsupported.c.OnAddinLoad({}));
});

test('ribbon.xml defines TabEqnTide with four equation and converter controls', () => {
  const xml = new DOMParser().parseFromString(fs.readFileSync(path.join(ADDIN, 'ribbon.xml'), 'utf8'), 'application/xml');
  const root = xml.documentElement;
  assert.equal(root.getAttribute('onLoad'), 'OnAddinLoad');
  const tab = Array.from(xml.getElementsByTagName('tab'))[0];
  assert.equal(tab.getAttribute('id'), 'TabEqnTide');
  const buttons = Array.from(xml.getElementsByTagName('button'));
  assert.deepEqual(buttons.map(node => node.getAttribute('id')),
    ['btnInsertEquation', 'btnEditEquation', 'btnToggleLatex', 'btnBatchConverter']);
  assert.deepEqual(buttons.map(node => node.getAttribute('label')),
    ['Insert Equation', 'Edit Equation', 'Toggle LaTeX', 'Batch Converter']);
  for (const button of buttons) {
    assert.equal(button.getAttribute('onAction'), 'OnAction');
    assert.equal(button.getAttribute('getImage'), 'GetImage');
  }
  assert.match(fs.readFileSync(path.join(ADDIN, 'index.html'), 'utf8'), /<script src="main\.js"/);
});

test('GetImage resolves distinct PNG assets and falls back to icon-32.png', () => {
  const { c } = setup();
  const expected = {
    btnInsertEquation: 'assets/icons/pencil-plus-32.png',
    btnEditEquation: 'assets/icons/edit-32.png',
    btnToggleLatex: 'assets/icons/tex-32.png',
    btnBatchConverter: 'assets/icons/file-type-docx-32.png'
  };
  assert.equal(new Set(Object.values(expected)).size, 4);
  for (const [id, relPath] of Object.entries(expected)) {
    assert.equal(c.GetImage({ Id: id }), relPath);
    assert.ok(fs.existsSync(path.join(ADDIN, relPath)), 'Missing ' + relPath);
  }
  assert.equal(c.GetImage({ Id: 'btnUpgradeLegacy' }), 'assets/icon-32.png');
  assert.equal(c.GetImage({ Id: 'unknown' }), 'assets/icon-32.png');
  assert.ok(fs.existsSync(path.join(ADDIN, 'assets/icon-32.png')));
});

test('X-EqnTide-Token is sent on bridge calls but never on /health', async () => {
  const { c, env } = setup();
  c.ajaxGet('http://127.0.0.1:17890/health', () => {});
  c.ajaxGet('http://127.0.0.1:17890/target', () => {});
  c.ajaxGet('http://127.0.0.1:17890/session/s1/wait', () => {});
  c.ajaxPost('http://127.0.0.1:17890/convert/snippet', '{}', () => {});
  c.ajaxPost('http://127.0.0.1:17890/window/show', '{}', () => {});
  await settle(env);
  assert.equal(env.requests[0].headers['X-EqnTide-Token'], undefined);
  for (const request of env.requests.slice(1)) assert.equal(request.headers['X-EqnTide-Token'], 'secret-token-value');
});

test('OnAction dispatches asynchronously without blocking the Ribbon thread', () => {
  const { c, env } = setup();
  const calls = [];
  c.InsertEquation = () => calls.push('insert');
  c.EditEquation = () => calls.push('edit');
  c.ToggleLatex = () => calls.push('toggle');
  c.OpenBatchConverter = () => calls.push('batch');
  for (const id of ['btnInsertEquation', 'btnEditEquation', 'btnToggleLatex', 'btnBatchConverter', 'btnOther']) {
    const before = calls.length;
    c.OnAction({ Id: id });
    assert.equal(calls.length, before, 'must defer to a timer');
    flushTimers(env);
    if (c.g_currentAction) c.finishOfficeAction(c.g_currentAction, 'completed', false);
  }
  assert.deepEqual(calls, ['insert', 'edit', 'toggle', 'batch']);
  c.OnAddinLoad({});
});

test('ColdStartDesktopEditor launches eqntide://open when the bridge is offline', async () => {
  const { c, env } = setup({ health: 503 });
  let resumed = false;
  c.ensureBridgeRunning(() => { resumed = true; });
  await settle(env);
  assert.equal(resumed, false);
  assert.deepEqual(env.shellExecuted[0], ['eqntide://open', '']);
  assert.equal(env.clickedUris.length, 1);
});

test('OpenBatchConverter shows the batch tab through /window/show', async () => {
  const { c, env } = setup();
  c.OpenBatchConverter();
  await settle(env);
  assert.deepEqual(requestsTo(env, 'POST', '/window/show')[0].body, { session_id: '', tab: 'batch' });
});

// ---------------------------------------------------------------------------
// Insert Equation
// ---------------------------------------------------------------------------

test('InsertEquation in mathtype mode adds a floating EMF picture with metadata and cleans temp files', async () => {
  const { c, env, host } = setup({ target: 'mathtype', waitData: MATHTYPE_READY });
  c.InsertEquation();
  await settle(env);
  const open = requestsTo(env, 'POST', '/session/open')[0].body;
  assert.equal(open.target_mode, 'mathtype');
  assert.equal(open.font_pt, 18);
  assert.equal(open.source_app, 'wps_slides');
  assert.equal(env.pictureCalls.length, 1);
  assert.equal(env.pictureCalls[0].file, MATHTYPE_READY.emf_path);
  assert.equal(env.pictureCalls[0].link, false);
  assert.equal(env.pictureCalls[0].save, true);
  const picture = host.main.list[0];
  assert.equal(picture.Width, 30);
  assert.equal(picture.Height, 18);
  assert.equal(picture.tagMap.get('EQNTIDE_MODE'), 'mathtype');
  assert.equal(picture.tagMap.get('EQNTIDE_MATHML'), MATHTYPE_READY.mathml);
  assert.equal(picture.tagMap.get('EQNTIDE_LATEX'), 'x');
  assert.match(picture.AlternativeText, /^EqnTide equation/);
  assert.match(picture.AlternativeText, /"latex":"x"/);
  assert.deepEqual(env.removed.sort(), [MATHTYPE_READY.emf_path, MATHTYPE_READY.png_path].sort());
  assert.equal(host.selected, picture);
});

test('InsertEquation authenticates session, window and wait requests', async () => {
  const { c, env } = setup();
  c.InsertEquation();
  await settle(env);
  for (const request of env.requests) {
    if (request.url.endsWith('/health')) assert.equal(request.headers['X-EqnTide-Token'], undefined);
    else if (!request.url.endsWith('/log')) assert.equal(request.headers['X-EqnTide-Token'], 'secret-token-value', request.url);
  }
  assert.ok(requestsTo(env, 'POST', '/window/show').length === 1);
});

test('EMF insertion falls back to PNG when AddPicture rejects emf_path', async () => {
  const { c, env, host } = setup({ rejectEmf: true });
  c.InsertEquation();
  await settle(env);
  assert.deepEqual(env.pictureCalls.map(call => call.file), [MATHTYPE_READY.emf_path, MATHTYPE_READY.png_path]);
  const picture = host.main.list[0];
  assert.equal(picture.Width, 30);
  assert.equal(picture.Height, 18);
  assert.equal(picture.tagMap.get('EQNTIDE_MATHML'), MATHTYPE_READY.mathml);
  assert.match(picture.AlternativeText, /eqntide-meta/);
  assert.deepEqual(env.alerts, []);
});

test('WPS Slides forces MathType and rejects OMML results without touching the deck or clipboard', async () => {
  const { c, env, host } = setup({ target: 'omml', waitData: OMML_READY });
  const box = host.addShape(host.main, 'textbox', 10, 10, 100, 30);
  box.text = 'before after';
  host.selection = host.textSelection(box, 7, 0);
  c.InsertEquation();
  await settle(env);
  const open = requestsTo(env, 'POST', '/session/open')[0].body;
  assert.equal(open.source_app, 'wps_slides');
  assert.equal(open.target_mode, 'mathtype');
  assert.match(env.alerts[0], /OMML insertion is not supported/);
  assert.equal(box.text, 'before after');
  assert.equal(host.slides.length, 1);
  assert.deepEqual(env.insertedFiles, []);
  assert.deepEqual(env.clipboard, []);
  assert.equal(host.clip, null);
});

test('EditEquation preloads picture metadata and replaces the picture in the same mode', async () => {
  const { c, env, host } = setup({ waitData: MATHTYPE_READY });
  const picture = tagEquation(host, host.addShape(host.main, 'picture', 120, 90, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>q</mi></math>', latex: 'q' });
  host.selection = host.shapeSelection([picture]);
  c.EditEquation();
  await settle(env);
  const open = requestsTo(env, 'POST', '/session/open')[0].body;
  assert.equal(open.data, '<math><mi>q</mi></math>');
  assert.equal(open.format, 'mathml');
  assert.equal(open.target_mode, 'mathtype');
  assert.equal(host.main.list.includes(picture), false, 'old picture removed');
  assert.equal(host.main.list.length, 1);
  assert.equal(host.main.list[0].Left, 120);
  assert.equal(host.main.list[0].Top, 90);
});

test('EditEquation rejects tagged and untagged native OMML before opening a session', async () => {
  for (const tagged of [false, true]) {
    const { c, env, host } = setup();
    const box = host.addShape(host.main, 'textbox', 20, 20, 100, 30);
    box.text = '\uFFFC';
    if (tagged) tagEquation(host, box, { mode: 'omml', mathml: '<math><mi>x</mi></math>', latex: 'x' });
    host.selection = host.shapeSelection([box]);
    c.EditEquation();
    await settle(env);
    assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
    assert.match(env.alerts[0], /OMML.*not supported/);
    assert.equal(box.text, '\uFFFC');
    assert.equal(host.clip, null);
  }
});

test('EditEquation declines delimited LaTeX text and points to Toggle LaTeX', async () => {
  const { c, env, host } = setup({ target: 'mathtype', waitData: MATHTYPE_READY });
  const box = host.addShape(host.main, 'textbox', 50, 60, 300, 40);
  box.text = 'Before $a+b$ after';
  host.selection = host.textSelection(box, 9, 0);
  c.EditEquation();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
  assert.match(env.alerts[0], /Select a single EqnTide equation picture.*Toggle LaTeX/);
  assert.equal(box.text, 'Before $a+b$ after');
});

test('EditEquation warns when multiple equations or shapes are selected', async () => {
  const { c, env, host } = setup({ target: 'mathtype', waitData: MATHTYPE_READY });
  const first = tagEquation(host, host.addShape(host.main, 'picture', 10, 20, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>x</mi></math>', latex: 'x' });
  const second = tagEquation(host, host.addShape(host.main, 'picture', 60, 20, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>y</mi></math>', latex: 'y' });
  host.selection = host.shapeSelection([first, second]);
  c.EditEquation();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
  assert.match(env.alerts[0], /Multiple equations are selected/);

  const plain = host.addShape(host.main, 'textbox', 120, 20, 80, 24);
  host.selection = host.shapeSelection([first, plain]);
  c.EditEquation();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
  assert.match(env.alerts[1], /Multiple objects are selected/);
});

test('EditEquation without an equation alerts the user and opens no session', async () => {
  const { c, env, host } = setup();
  const box = host.addShape(host.main, 'textbox', 50, 60, 300, 40);
  box.text = 'plain text only';
  host.selection = host.textSelection(box, 2, 0);
  c.EditEquation();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
  assert.equal(env.alerts.length, 1);
});

// ---------------------------------------------------------------------------
// Toggle LaTeX
// ---------------------------------------------------------------------------

test('ToggleLatex turns a selected EqnTide picture into a $...$ textbox at its coordinates and back', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const picture = tagEquation(host, host.addShape(host.main, 'picture', 120, 90, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>x</mi></math>', latex: 'x^2' });
  host.selection = host.shapeSelection([picture]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(host.main.list.includes(picture), false);
  const box = host.main.list[0];
  assert.equal(box.kind, 'textbox');
  assert.equal(box.text, '$x^2$');
  assert.equal(box.Left, 120);
  assert.equal(box.Top, 90);
  assert.equal(host.selected, box);

  host.selection = host.shapeSelection([box]);
  c.ToggleLatex();
  await settle(env);
  const convertReq = requestsTo(env, 'POST', '/convert/snippets').pop().body;
  assert.equal(convertReq.source_app, 'wps_slides');
  assert.equal(convertReq.operation, 'toggle_tex');
  assert.ok(convertReq.action_id);
  assert.equal(convertReq.items[0].to, 'picture');
  assert.equal(convertReq.items[0].data, '$x^2$');
  assert.equal(host.main.list.length, 1, 'formula-only textbox removed');
  assert.equal(host.main.list[0].kind, 'picture');
  assert.equal(host.main.list[0].tagMap.get('EQNTIDE_LATEX'), 'x^2');
  assert.deepEqual(env.alerts, []);
});

test('ToggleLatex uses pictures when the shared target is OMML', async () => {
  const { c, env, host } = setup({ target: 'omml' });
  const box = host.addShape(host.main, 'textbox', 20, 20, 200, 30);
  box.text = '$x$';
  host.selection = host.shapeSelection([box]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/convert/snippets')[0].body.items[0].to, 'picture');
  assert.deepEqual(env.clipboard, []);
});

test('ToggleLatex removes a LaTeX-only textbox once its formula became a picture', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const box = host.addShape(host.main, 'textbox', 50, 60, 300, 40);
  box.text = '$a$ $b$';
  host.selection = host.shapeSelection([box]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(host.main.list.includes(box), false);
  assert.equal(host.main.list.filter(shape => shape.kind === 'picture').length, 2);
});

test('ToggleLatex isolates HTTP 422 failures and reports found/converted/skipped counts', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const box = host.addShape(host.main, 'textbox', 50, 60, 400, 40);
  box.text = 'ok $a$ bad $BAD$ ok $b$';
  host.selection = host.textSelection(box, 0, box.text.length);
  c.ToggleLatex();
  await settle(env);
  assert.equal(box.text, 'ok  bad $BAD$ ok ', 'invalid formula remains intact');
  assert.equal(host.main.list.filter(shape => shape.kind === 'picture').length, 2);
  assert.deepEqual({ found: c.g_lastToggleSummary.found, converted: c.g_lastToggleSummary.converted, skipped: c.g_lastToggleSummary.skipped },
    { found: 3, converted: 2, skipped: 1 });
  assert.equal(env.alerts.length, 1);
  assert.match(env.alerts[0], /found 3, converted 2, skipped 1/);
});

test('ToggleLatex skips escaped \\$ and implausibly long spans', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const box = host.addShape(host.main, 'textbox', 50, 60, 400, 40);
  box.text = 'cost \\$5 and \\$6 then $' + 'x'.repeat(2100) + '$';
  host.selection = host.shapeSelection([box]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/analyze/latex').length, 1);
  assert.equal(requestsTo(env, 'POST', '/convert/snippets').length, 0);
  assert.equal(env.alerts.length, 1, 'reports nothing found');
});

test('hasDelimitedLatexCue skips lone $ and lone backslash for delimited/caret but never bare_check', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const loneDollar = host.addShape(host.main, 'textbox', 10, 10, 200, 30);
  loneDollar.text = 'Price is $5 only';
  const loneSlash = host.addShape(host.main, 'textbox', 10, 50, 200, 30);
  loneSlash.text = 'C:\\Users\\demo\\file';
  host.selection = host.shapeSelection([loneDollar, loneSlash]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/analyze/latex').length, 0);
  assert.equal(requestsTo(env, 'POST', '/convert/snippets').length, 0);

  let bareResult = null;
  c.analyzeLatexRemote('Price is $5 only', { mode: 'delimited' }, (err, res) => {
    assert.equal(err, null);
    assert.equal(res.matches.length, 0);
  });
  c.analyzeLatexRemote('C:\\Users\\demo\\file', { mode: 'caret', caret_utf16: 3 }, (err, res) => {
    assert.equal(err, null);
    assert.equal(res.matches.length, 0);
  });
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/analyze/latex').length, 0);

  c.analyzeLatexRemote('x^2 + 1 = 0', { mode: 'bare_check' }, (err, res) => {
    assert.equal(err, null);
    bareResult = res;
  });
  c.analyzeLatexRemote('inline \\(a+b\\) and \\[c+d\\]', { mode: 'delimited' }, (err, res) => {
    assert.equal(err, null);
    assert.equal(res.matches.length, 2);
  });
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/analyze/latex').length, 2);
  assert.ok(bareResult);
});

test('ToggleLatex preserves reverse-offset replacement across multiple multi-formula textboxes', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const proseBox = host.addShape(host.main, 'textbox', 10, 10, 300, 30);
  proseBox.text = 'Start $a$ middle $b$ end';
  const pureBox = host.addShape(host.main, 'textbox', 10, 60, 300, 30);
  pureBox.text = '$c$ $d$';
  host.selection = host.shapeSelection([proseBox, pureBox]);
  c.ToggleLatex();
  await settle(env);
  const convertReqs = requestsTo(env, 'POST', '/convert/snippets');
  assert.equal(convertReqs.length, 1);
  assert.deepEqual(convertReqs[0].body.items.map(item => item.data), ['$b$', '$a$', '$d$', '$c$']);
  assert.equal(proseBox.text, 'Start  middle  end');
  assert.equal(host.main.list.includes(proseBox), true);
  assert.equal(host.main.list.includes(pureBox), false, 'formula-only textbox deleted after both spans convert');
  assert.equal(host.main.list.filter(shape => shape.kind === 'picture').length, 4);
  assert.deepEqual(env.alerts, []);
});

test('ToggleLatex caches readMeta once per equation shape and skips Select when toggling multiple shapes', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const pic1 = tagEquation(host, host.addShape(host.main, 'picture', 10, 10, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>a</mi></math>', latex: 'a' });
  const pic2 = tagEquation(host, host.addShape(host.main, 'picture', 10, 60, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>b</mi></math>', latex: 'b' });
  const originalReadMeta = c.readMeta;
  let readMetaCalls = 0;
  c.readMeta = function (shape) {
    readMetaCalls++;
    return originalReadMeta(shape);
  };
  let selectCalls = 0;
  const origAddTextbox = host.main.Shapes.AddTextbox.bind(host.main.Shapes);
  host.main.Shapes.AddTextbox = function (...args) {
    const tb = origAddTextbox(...args);
    tb.Select = () => { selectCalls++; host.selected = tb; };
    return tb;
  };
  host.selection = host.shapeSelection([pic1, pic2]);
  c.ToggleLatex();
  await settle(env);
  assert.equal(readMetaCalls, 2, 'readMeta must be called once per selected shape');
  assert.equal(selectCalls, 0, 'Select() must be skipped when converting multiple equation shapes');
  assert.equal(host.main.list.filter(shape => shape.kind === 'textbox').length, 2);
  assert.deepEqual(env.alerts, []);
});

test('ToggleLatex batches 20 textboxes in 1 snippet chunk and bounds /analyze/latex concurrency to <= 8 preserving order', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  assert.equal(c.MAX_BATCH_CHUNK_ITEMS, 32);
  assert.equal(c.MAX_BATCH_CHUNK_BYTES, 2 * 1024 * 1024);

  const boxes = [];
  for (let i = 0; i < 20; i++) {
    const box = host.addShape(host.main, 'textbox', 20, 20 + i * 25, 200, 20);
    box.text = `$x_${i}$`;
    boxes.push(box);
  }
  let activeAnalyze = 0;
  let maxActiveAnalyze = 0;
  const origAnalyze = c.analyzeLatexRemote;
  c.analyzeLatexRemote = function (text, options, callback) {
    activeAnalyze++;
    if (activeAnalyze > maxActiveAnalyze) maxActiveAnalyze = activeAnalyze;
    const delayMatch = /\$x_(\d+)\$/.exec(text);
    const delaySteps = delayMatch ? (20 - Number(delayMatch[1])) % 5 : 0;
    origAnalyze(text, options, (err, res) => {
      if (delaySteps > 0) {
        c.setTimeout(() => { activeAnalyze--; callback(err, res); }, delaySteps);
      } else {
        activeAnalyze--;
        callback(err, res);
      }
    });
  };

  host.selection = host.shapeSelection(boxes);
  c.ToggleLatex();
  for (let round = 0; round < 30; round++) {
    await settle(env);
    if (env.timers.length > 0) flushTimers(env);
  }
  await settle(env);

  assert.ok(maxActiveAnalyze >= 2 && maxActiveAnalyze <= 8, 'expected bounded concurrency 2..8, got ' + maxActiveAnalyze);
  const convertReqs = requestsTo(env, 'POST', '/convert/snippets');
  assert.equal(convertReqs.length, 1, 'all 20 textboxes fit in 1 batch chunk of size 32');
  assert.deepEqual(convertReqs[0].body.items.map(item => item.data), boxes.map((_, i) => `$x_${i}$`));
  assert.equal(host.main.list.filter(shape => shape.kind === 'picture').length, 20);
  assert.equal(host.main.list.filter(shape => shape.kind === 'textbox').length, 0);
  assert.deepEqual(env.alerts, []);
});

test('ToggleLatex safely skips tagged and untagged native OMML in mixed selections without probing TextRange2', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  const picture = tagEquation(host, host.addShape(host.main, 'picture', 10, 10, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>a</mi></math>', latex: 'a' });
  const taggedOmml = tagEquation(host, host.addShape(host.main, 'textbox', 10, 40, 120, 24),
    { mode: 'omml', mathml: '<math><mi>b</mi></math>', latex: 'b' });
  taggedOmml.text = '1/2x';
  Object.defineProperty(taggedOmml, 'TextRange2', {
    get() { throw new Error('TextRange2 must never be probed'); }
  });
  const untaggedOmml = host.addShape(host.main, 'textbox', 10, 70, 120, 24);
  untaggedOmml.text = 'x+y';
  Object.defineProperty(untaggedOmml, 'TextRange2', {
    get() { throw new Error('TextRange2 must never be probed'); }
  });
  const latexBox = host.addShape(host.main, 'textbox', 10, 100, 120, 24);
  latexBox.text = '$z^2$';

  host.selection = host.shapeSelection([picture, taggedOmml, untaggedOmml, latexBox]);
  c.ToggleLatex();
  await settle(env);

  assert.equal(host.main.list.includes(picture), false, 'MathType picture converted to textbox');
  assert.equal(host.main.list.includes(latexBox), false, 'delimited LaTeX textbox converted to picture');
  assert.equal(host.main.list.includes(taggedOmml), true, 'tagged OMML shape untouched');
  assert.equal(taggedOmml.text, '1/2x');
  assert.equal(host.main.list.includes(untaggedOmml), true, 'untagged native OMML shape untouched');
  assert.equal(untaggedOmml.text, 'x+y');
  assert.ok(host.main.list.some(shape => shape.kind === 'textbox' && shape.text === '$a$'));
  assert.ok(host.main.list.some(shape => shape.kind === 'picture' && shape.tagMap.get('EQNTIDE_LATEX') === 'z^2'));
  assert.deepEqual(requestsTo(env, 'POST', '/diagnostics/client-error'), []);
  assert.deepEqual(env.alerts, []);
});

test('ToggleLatex shows non-error notice when selection contains only tagged or untagged OMML', async () => {
  // 1. Shape selection with only tagged OMML
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const taggedOmml = tagEquation(host, host.addShape(host.main, 'textbox', 10, 40, 120, 24),
      { mode: 'omml', mathml: '<math><mi>b</mi></math>', latex: 'b' });
    taggedOmml.text = '1/2x';
    Object.defineProperty(taggedOmml, 'TextRange2', {
      get() { throw new Error('TextRange2 must never be probed'); }
    });
    host.selection = host.shapeSelection([taggedOmml]);
    c.ToggleLatex();
    await settle(env);
    assert.equal(host.main.list.length, 1);
    assert.equal(taggedOmml.text, '1/2x');
    assert.deepEqual(requestsTo(env, 'POST', '/diagnostics/client-error'), []);
    assert.deepEqual(env.alerts, ['Native OMML equations are not supported in WPS Slides.']);
  }

  // 2. Text selection inside a tagged OMML shape
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const taggedOmml = tagEquation(host, host.addShape(host.main, 'textbox', 10, 40, 120, 24),
      { mode: 'omml', mathml: '<math><mi>b</mi></math>', latex: 'b' });
    taggedOmml.text = '1/2x';
    host.selection = host.textSelection(taggedOmml, 0, 2);
    c.ToggleLatex();
    await settle(env);
    assert.equal(taggedOmml.text, '1/2x');
    assert.deepEqual(requestsTo(env, 'POST', '/diagnostics/client-error'), []);
    assert.deepEqual(env.alerts, ['Native OMML equations are not supported in WPS Slides.']);
  }

  // 3. Shape selection with only untagged native OMML
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const untaggedOmml = host.addShape(host.main, 'textbox', 10, 70, 120, 24);
    untaggedOmml.text = 'x+y';
    Object.defineProperty(untaggedOmml, 'TextRange2', {
      get() { throw new Error('TextRange2 must never be probed'); }
    });
    host.selection = host.shapeSelection([untaggedOmml]);
    c.ToggleLatex();
    await settle(env);
    assert.equal(untaggedOmml.text, 'x+y');
    assert.deepEqual(requestsTo(env, 'POST', '/diagnostics/client-error'), []);
    assert.deepEqual(env.alerts, ['No EqnTide equations or LaTeX formulas found in the selection.']);
  }
});

test('WPS Slides parity: bare LaTeX toggle, grouped/linked rejection, empty metadata decline, slide-center insert, and textbox wrap', async () => {
  // 1. Highlighted bare LaTeX converts via bare_check
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const origAnalyze = env.analyzeLatex;
    env.analyzeLatex = body => body.mode === 'bare_check'
      ? { status: 200, json: { status: 'ok', matches: [], enclosing_index: null, is_bare_latex: true } }
      : origAnalyze(body);
    const box = host.addShape(host.main, 'textbox', 20, 30, 200, 30);
    box.text = 'x^2 + 1 = 0';
    host.selection = host.textSelection(box, 0, box.text.length);
    c.ToggleLatex();
    await settle(env);
    assert.equal(requestsTo(env, 'POST', '/analyze/latex')[0].body.mode, 'bare_check');
    assert.equal(host.main.list.filter(shape => shape.kind === 'picture').length, 1);
    assert.deepEqual(env.alerts, []);
  }

  // 2. Top-level grouped and linked shapes are rejected in EditEquation and ToggleLatex
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const group = host.addShape(host.main, 'picture', 10, 10, 60, 40);
    group.Type = 6;
    host.selection = host.shapeSelection([group]);
    c.EditEquation();
    await settle(env);
    assert.match(env.alerts.pop(), /Grouped or linked targets cannot be replaced safely/);
    c.ToggleLatex();
    await settle(env);
    assert.match(env.alerts.pop(), /Grouped or linked targets cannot be replaced safely/);
  }

  // 3. Corrupted equation picture with empty mathml and latex declines EditEquation
  {
    const { c, env, host } = setup({ target: 'mathtype' });
    const broken = tagEquation(host, host.addShape(host.main, 'picture', 20, 20, 40, 20),
      { mode: 'mathtype', mathml: '', latex: '' });
    host.selection = host.shapeSelection([broken]);
    c.EditEquation();
    await settle(env);
    assert.equal(requestsTo(env, 'POST', '/session/open').length, 0);
    assert.match(env.alerts.pop(), /does not contain EqnTide equation metadata/);
  }

  // 4. Default InsertEquation places at slide center, addLatexTextbox enables WordWrap/AutoSize, and getSlideFontSize falls back to shape font
  {
    const { c, env, host } = setup({ target: 'mathtype', waitData: MATHTYPE_READY });
    c.InsertEquation();
    await settle(env);
    const placed = host.main.list[0];
    assert.equal(placed.Left, (960 - 240) / 2);
    assert.equal(placed.Top, (540 - 48) / 2);
    host.selection = host.shapeSelection([placed]);
    c.ToggleLatex();
    await settle(env);
    const box = host.main.list[0];
    assert.equal(box.TextFrame.WordWrap, true);
    assert.equal(box.TextFrame.AutoSize, 1);
    assert.ok(box.Width >= 140);
    assert.ok(box.Height >= 36);
    assert.equal(c.getSlideFontSize({ Font: { Size: -2 } }, { TextFrame: { TextRange: { Font: { Size: 24 } } } }), 24);
  }
});

test('WPS Slides Linux sentinel ActionSettings (-1 with empty hyperlink/run/sound) allows edit/toggle while rejecting real actions', async () => {
  const { c, env, host } = setup({ target: 'mathtype', waitData: MATHTYPE_READY });
  const sentinelActions = {
    Item() {
      return {
        Action: -1,
        Hyperlink: { Address: '', SubAddress: '' },
        Run: '',
        SlideShowName: '',
        ActionVerb: '',
        AnimateAction: 0,
        SoundEffect: { Type: 0 }
      };
    }
  };
  const picture = tagEquation(host, host.addShape(host.main, 'picture', 40, 50, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>x</mi></math>', latex: 'x' });
  picture.ActionSettings = sentinelActions;
  host.selection = host.shapeSelection([picture]);
  c.EditEquation();
  await settle(env);
  assert.equal(requestsTo(env, 'POST', '/session/open').length, 1);
  assert.deepEqual(env.alerts, []);

  // A -1 action with a real hyperlink or run or animate flag must still be rejected.
  const linked = tagEquation(host, host.addShape(host.main, 'picture', 40, 90, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>y</mi></math>', latex: 'y' });
  linked.ActionSettings = {
    Item() {
      return {
        Action: -1,
        Hyperlink: { Address: 'https://example.com', SubAddress: '' },
        Run: '',
        AnimateAction: 0,
        SoundEffect: { Type: 0 }
      };
    }
  };
  host.selection = host.shapeSelection([linked]);
  c.EditEquation();
  await settle(env);
  assert.match(env.alerts.pop(), /Targets with hyperlinks or slide-show actions cannot be replaced safely/);
});

test('hostOnAction btnEditEquation preserves active slide for empty and multi-equation selections', async () => {
  const { c, env, host } = setup({ target: 'mathtype' });
  host.selection = { Type: 0 };
  c.hostOnAction({ Id: 'btnEditEquation' });
  flushTimers(env);
  await settle(env);
  assert.match(env.alerts.pop(), /Select a single EqnTide equation picture to edit/);

  const first = tagEquation(host, host.addShape(host.main, 'picture', 20, 20, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>a</mi></math>', latex: 'a' });
  const second = tagEquation(host, host.addShape(host.main, 'picture', 80, 20, 30, 18),
    { mode: 'mathtype', mathml: '<math><mi>b</mi></math>', latex: 'b' });
  host.selection = host.shapeSelection([first, second]);
  c.hostOnAction({ Id: 'btnEditEquation' });
  flushTimers(env);
  await settle(env);
  assert.match(env.alerts.pop(), /Multiple equations are selected\. Select a single EqnTide equation to edit\./);
});

module.exports = { setup, settle, flushTimers, tagEquation, MATHTYPE_READY };

if (require.main === module) (async () => {
  let failed = 0;
  for (const [name, fn] of tests) {
    try {
      await fn();
      console.log('ok - ' + name);
    } catch (error) {
      failed++;
      console.error('not ok - ' + name + '\n' + (error && error.stack ? error.stack : error));
    }
  }
  if (failed) {
    console.error(failed + ' WPS Slides test(s) failed');
    process.exit(1);
  }
  console.log('WPS Slides regression tests passed (' + tests.length + ')');
})();
