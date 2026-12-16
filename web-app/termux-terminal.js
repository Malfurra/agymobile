/* Singularity 1:1 Termux Mobile Terminal Emulator + Ubuntu 24.04 LTS PRoot Client
 * Zero external CDN dependencies — full VT100 / xterm-256color / TrueColor Canvas renderer,
 * alternate screen buffer (nano/vim/htop/less), Termux 2-row Extra Keys bar, and Session Drawer.
 */
(function () {
  'use strict';

  const ANSI_16 = [
    '#000000', '#cd3131', '#0dbc79', '#e5e510', '#2472c8', '#bc3fbc', '#11a8cd', '#e5e5e5',
    '#666666', '#f14c4c', '#23d18b', '#f5f543', '#3b8eea', '#d670d6', '#29b8db', '#ffffff'
  ];

  const DEFAULT_FG = '#e6e6e6';
  const DEFAULT_BG = '#000000';
  const CURSOR_BG = '#d4d4d8';

  function color256(n) {
    if (n < 0 || n > 255) return DEFAULT_FG;
    if (n < 16) return ANSI_16[n];
    if (n >= 232) {
      const v = 8 + (n - 232) * 10;
      return 'rgb(' + v + ',' + v + ',' + v + ')';
    }
    const idx = n - 16;
    const r = Math.floor(idx / 36);
    const g = Math.floor((idx % 36) / 6);
    const b = idx % 6;
    const steps = [0, 95, 135, 175, 215, 255];
    return 'rgb(' + steps[r] + ',' + steps[g] + ',' + steps[b] + ')';
  }

  function makeCell(ch, fg, bg, flags) {
    return { ch: ch || ' ', fg: fg || null, bg: bg || null, flags: flags || 0 };
  }

  function makeBlankRow(cols) {
    const row = new Array(cols);
    for (let i = 0; i < cols; i++) row[i] = makeCell(' ', null, null, 0);
    return row;
  }

  class VtScreen {
    constructor(cols, rows, maxScrollback) {
      this.cols = Math.max(20, cols || 80);
      this.rows = Math.max(8, rows || 24);
      this.maxScrollback = maxScrollback || 2000;
      this.scrollback = [];
      this.grid = this._allocGrid(this.cols, this.rows);
      this.altGrid = null;
      this.savedMain = null;
      this.inAlt = false;
      this.cx = 0;
      this.cy = 0;
      this.scrollTop = 0;
      this.scrollBottom = this.rows - 1;
      this.wrapPending = false;
      this.cursorVisible = true;
      this.appCursorKeys = false;
      this.bracketedPaste = false;
      this.savedCursor = { cx: 0, cy: 0, fg: null, bg: null, flags: 0 };
      this.fg = null;
      this.bg = null;
      this.flags = 0; // bit0=bold, bit1=dim, bit2=italic, bit3=underline, bit4=inverse
      this.state = 0; // 0=normal, 1=ESC, 2=CSI, 3=OSC, 4=OSC_ESC, 5=CHARSET
      this.csiBuf = '';
      this.oscBuf = '';
      this.scrollOffset = 0; // 0 = pinned at bottom
      this.title = '';
      this.onTitle = null;
      this.onReply = null;
    }

    _allocGrid(cols, rows) {
      const g = new Array(rows);
      for (let r = 0; r < rows; r++) g[r] = makeBlankRow(cols);
      return g;
    }

    reset() {
      this.inAlt = false;
      this.altGrid = null;
      this.savedMain = null;
      this.grid = this._allocGrid(this.cols, this.rows);
      this.cx = 0;
      this.cy = 0;
      this.scrollTop = 0;
      this.scrollBottom = this.rows - 1;
      this.wrapPending = false;
      this.cursorVisible = true;
      this.appCursorKeys = false;
      this.bracketedPaste = false;
      this.fg = null;
      this.bg = null;
      this.flags = 0;
      this.state = 0;
      this.csiBuf = '';
      this.oscBuf = '';
      this.scrollOffset = 0;
    }

    resize(newCols, newRows) {
      const c = Math.max(20, Math.min(240, Math.floor(newCols)));
      const r = Math.max(8, Math.min(120, Math.floor(newRows)));
      if (c === this.cols && r === this.rows) return false;
      const oldGrid = this.grid;
      const nextGrid = this._allocGrid(c, r);
      const copyRows = Math.min(oldGrid.length, r);
      for (let y = 0; y < copyRows; y++) {
        const src = oldGrid[y];
        const copyCols = Math.min(src.length, c);
        for (let x = 0; x < copyCols; x++) nextGrid[y][x] = src[x];
      }
      this.cols = c;
      this.rows = r;
      this.grid = nextGrid;
      this.scrollTop = 0;
      this.scrollBottom = r - 1;
      this.cx = Math.min(this.cx, c - 1);
      this.cy = Math.min(this.cy, r - 1);
      this.wrapPending = false;
      return true;
    }

    _scrollUpRegion(count) {
      const n = Math.max(1, count || 1);
      const top = this.scrollTop;
      const bot = this.scrollBottom;
      for (let k = 0; k < n; k++) {
        const removed = this.grid.splice(top, 1)[0];
        if (!this.inAlt && top === 0 && bot === this.rows - 1 && removed) {
          this.scrollback.push(removed);
          if (this.scrollback.length > this.maxScrollback) {
            this.scrollback.shift();
          }
          if (this.scrollOffset > 0) {
            this.scrollOffset = Math.min(this.scrollback.length, this.scrollOffset + 1);
          }
        }
        this.grid.splice(bot, 0, makeBlankRow(this.cols));
      }
    }

    _scrollDownRegion(count) {
      const n = Math.max(1, count || 1);
      const top = this.scrollTop;
      const bot = this.scrollBottom;
      for (let k = 0; k < n; k++) {
        this.grid.splice(bot, 1);
        this.grid.splice(top, 0, makeBlankRow(this.cols));
      }
    }

    _lineFeed() {
      this.wrapPending = false;
      if (this.cy === this.scrollBottom) {
        this._scrollUpRegion(1);
      } else if (this.cy < this.rows - 1) {
        this.cy += 1;
      }
    }

    _reverseIndex() {
      this.wrapPending = false;
      if (this.cy === this.scrollTop) {
        this._scrollDownRegion(1);
      } else if (this.cy > 0) {
        this.cy -= 1;
      }
    }

    _putChar(ch) {
      if (this.wrapPending) {
        this.cx = 0;
        this._lineFeed();
        this.wrapPending = false;
      }
      if (this.cy >= 0 && this.cy < this.rows && this.cx >= 0 && this.cx < this.cols) {
        this.grid[this.cy][this.cx] = makeCell(ch, this.fg, this.bg, this.flags);
      }
      if (this.cx >= this.cols - 1) {
        this.wrapPending = true;
      } else {
        this.cx += 1;
      }
    }

    write(text) {
      for (let i = 0; i < text.length; i++) {
        const code = text.charCodeAt(i);
        let ch = text[i];
        // Handle UTF-16 surrogate pairs cleanly
        if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
          const next = text.charCodeAt(i + 1);
          if (next >= 0xdc00 && next <= 0xdfff) {
            ch = text.slice(i, i + 2);
            i += 1;
          }
        }

        if (this.state === 0) {
          if (code === 0x1b) {
            this.state = 1;
          } else if (code === 0x0d) {
            this.cx = 0;
            this.wrapPending = false;
          } else if (code === 0x0a || code === 0x0b || code === 0x0c) {
            this._lineFeed();
          } else if (code === 0x08) {
            this.wrapPending = false;
            if (this.cx > 0) this.cx -= 1;
          } else if (code === 0x09) {
            this.wrapPending = false;
            this.cx = Math.min(this.cols - 1, (Math.floor(this.cx / 8) + 1) * 8);
          } else if (code === 0x07 || code === 0x00 || code === 0x0e || code === 0x0f) {
            // ignore BEL / NUL / shift-in/out
          } else if (code >= 0x20) {
            this._putChar(ch);
          }
        } else if (this.state === 1) {
          if (ch === '[') {
            this.state = 2;
            this.csiBuf = '';
          } else if (ch === ']') {
            this.state = 3;
            this.oscBuf = '';
          } else if (ch === '(' || ch === ')' || ch === '*' || ch === '+') {
            this.state = 5;
          } else {
            this._execEsc(ch);
            this.state = 0;
          }
        } else if (this.state === 2) {
          if (code >= 0x40 && code <= 0x7e) {
            this._execCsi(this.csiBuf, ch);
            this.state = 0;
            this.csiBuf = '';
          } else if (this.csiBuf.length < 96) {
            this.csiBuf += ch;
          } else {
            this.state = 0;
            this.csiBuf = '';
          }
        } else if (this.state === 3) {
          if (code === 0x07) {
            this._execOsc(this.oscBuf);
            this.state = 0;
            this.oscBuf = '';
          } else if (code === 0x1b) {
            this.state = 4;
          } else if (this.oscBuf.length < 512) {
            this.oscBuf += ch;
          }
        } else if (this.state === 4) {
          if (ch === '\\') {
            this._execOsc(this.oscBuf);
          }
          this.state = 0;
          this.oscBuf = '';
        } else if (this.state === 5) {
          this.state = 0;
        }
      }
    }

    _execEsc(ch) {
      if (ch === '7') {
        this.savedCursor = { cx: this.cx, cy: this.cy, fg: this.fg, bg: this.bg, flags: this.flags };
      } else if (ch === '8') {
        this.cx = Math.min(this.cols - 1, this.savedCursor.cx);
        this.cy = Math.min(this.rows - 1, this.savedCursor.cy);
        this.fg = this.savedCursor.fg;
        this.bg = this.savedCursor.bg;
        this.flags = this.savedCursor.flags;
        this.wrapPending = false;
      } else if (ch === 'D') {
        this._lineFeed();
      } else if (ch === 'M') {
        this._reverseIndex();
      } else if (ch === 'E') {
        this.cx = 0;
        this._lineFeed();
      } else if (ch === 'c') {
        this.reset();
      }
    }

    _execOsc(buf) {
      const semi = buf.indexOf(';');
      if (semi <= 0) return;
      const cmd = buf.slice(0, semi);
      const val = buf.slice(semi + 1).trim();
      if ((cmd === '0' || cmd === '2') && val) {
        this.title = val;
        if (typeof this.onTitle === 'function') this.onTitle(val);
      }
    }

    _execCsi(rawParams, finalCh) {
      const isPriv = rawParams.startsWith('?');
      const clean = isPriv ? rawParams.slice(1) : rawParams.replace(/^[><=!]/, '');
      const parts = clean === '' ? [] : clean.split(';').map((s) => parseInt(s, 10));
      const p = (idx, def) => (idx < parts.length && Number.isFinite(parts[idx]) ? parts[idx] : def);

      if (isPriv) {
        const set = finalCh === 'h';
        if (finalCh !== 'h' && finalCh !== 'l') return;
        for (const mode of parts) {
          if (mode === 25) {
            this.cursorVisible = set;
          } else if (mode === 1) {
            this.appCursorKeys = set;
          } else if (mode === 2004) {
            this.bracketedPaste = set;
          } else if (mode === 1049 || mode === 1047 || mode === 47) {
            if (set && !this.inAlt) {
              this.savedMain = {
                grid: this.grid,
                cx: this.cx,
                cy: this.cy,
                scrollTop: this.scrollTop,
                scrollBottom: this.scrollBottom
              };
              this.grid = this._allocGrid(this.cols, this.rows);
              this.cx = 0;
              this.cy = 0;
              this.scrollTop = 0;
              this.scrollBottom = this.rows - 1;
              this.inAlt = true;
              this.scrollOffset = 0;
            } else if (!set && this.inAlt && this.savedMain) {
              this.grid = this.savedMain.grid;
              this.cx = Math.min(this.cols - 1, this.savedMain.cx);
              this.cy = Math.min(this.rows - 1, this.savedMain.cy);
              this.scrollTop = 0;
              this.scrollBottom = this.rows - 1;
              this.savedMain = null;
              this.inAlt = false;
            }
          }
        }
        return;
      }

      this.wrapPending = false;
      switch (finalCh) {
        case 'A':
          this.cy = Math.max(this.scrollTop, this.cy - Math.max(1, p(0, 1)));
          break;
        case 'B':
          this.cy = Math.min(this.scrollBottom, this.cy + Math.max(1, p(0, 1)));
          break;
        case 'C':
          this.cx = Math.min(this.cols - 1, this.cx + Math.max(1, p(0, 1)));
          break;
        case 'D':
          this.cx = Math.max(0, this.cx - Math.max(1, p(0, 1)));
          break;
        case 'E':
          this.cx = 0;
          this.cy = Math.min(this.scrollBottom, this.cy + Math.max(1, p(0, 1)));
          break;
        case 'F':
          this.cx = 0;
          this.cy = Math.max(this.scrollTop, this.cy - Math.max(1, p(0, 1)));
          break;
        case 'G':
          this.cx = Math.max(0, Math.min(this.cols - 1, p(0, 1) - 1));
          break;
        case 'd':
          this.cy = Math.max(0, Math.min(this.rows - 1, p(0, 1) - 1));
          break;
        case 'H':
        case 'f':
          this.cy = Math.max(0, Math.min(this.rows - 1, p(0, 1) - 1));
          this.cx = Math.max(0, Math.min(this.cols - 1, p(1, 1) - 1));
          break;
        case 'J': {
          const mode = p(0, 0);
          if (mode === 0) {
            for (let x = this.cx; x < this.cols; x++) this.grid[this.cy][x] = makeCell(' ', null, this.bg, 0);
            for (let y = this.cy + 1; y < this.rows; y++) this.grid[y] = makeBlankRow(this.cols);
          } else if (mode === 1) {
            for (let y = 0; y < this.cy; y++) this.grid[y] = makeBlankRow(this.cols);
            for (let x = 0; x <= this.cx; x++) this.grid[this.cy][x] = makeCell(' ', null, this.bg, 0);
          } else if (mode === 2 || mode === 3) {
            for (let y = 0; y < this.rows; y++) this.grid[y] = makeBlankRow(this.cols);
            if (mode === 3) {
              this.scrollback = [];
              this.scrollOffset = 0;
            }
          }
          break;
        }
        case 'K': {
          const mode = p(0, 0);
          const row = this.grid[this.cy];
          if (!row) break;
          if (mode === 0) {
            for (let x = this.cx; x < this.cols; x++) row[x] = makeCell(' ', null, this.bg, 0);
          } else if (mode === 1) {
            for (let x = 0; x <= this.cx; x++) row[x] = makeCell(' ', null, this.bg, 0);
          } else if (mode === 2) {
            for (let x = 0; x < this.cols; x++) row[x] = makeCell(' ', null, this.bg, 0);
          }
          break;
        }
        case 'X': {
          const n = Math.max(1, p(0, 1));
          const row = this.grid[this.cy];
          if (row) {
            for (let x = this.cx; x < Math.min(this.cols, this.cx + n); x++) {
              row[x] = makeCell(' ', null, this.bg, 0);
            }
          }
          break;
        }
        case 'P': {
          const n = Math.max(1, p(0, 1));
          const row = this.grid[this.cy];
          if (row) {
            row.splice(this.cx, n);
            while (row.length < this.cols) row.push(makeCell(' ', null, this.bg, 0));
          }
          break;
        }
        case '@': {
          const n = Math.max(1, p(0, 1));
          const row = this.grid[this.cy];
          if (row) {
            for (let k = 0; k < n; k++) row.splice(this.cx, 0, makeCell(' ', null, this.bg, 0));
            row.length = this.cols;
          }
          break;
        }
        case 'L': {
          const n = Math.max(1, p(0, 1));
          for (let k = 0; k < n; k++) {
            this.grid.splice(this.scrollBottom, 1);
            this.grid.splice(this.cy, 0, makeBlankRow(this.cols));
          }
          break;
        }
        case 'M': {
          const n = Math.max(1, p(0, 1));
          for (let k = 0; k < n; k++) {
            this.grid.splice(this.cy, 1);
            this.grid.splice(this.scrollBottom, 0, makeBlankRow(this.cols));
          }
          break;
        }
        case 'S':
          this._scrollUpRegion(Math.max(1, p(0, 1)));
          break;
        case 'T':
          this._scrollDownRegion(Math.max(1, p(0, 1)));
          break;
        case 'r': {
          const top = Math.max(1, p(0, 1)) - 1;
          const bot = Math.min(this.rows, p(1, this.rows)) - 1;
          if (top < bot) {
            this.scrollTop = top;
            this.scrollBottom = bot;
          } else {
            this.scrollTop = 0;
            this.scrollBottom = this.rows - 1;
          }
          this.cx = 0;
          this.cy = 0;
          break;
        }
        case 's':
          this.savedCursor = { cx: this.cx, cy: this.cy, fg: this.fg, bg: this.bg, flags: this.flags };
          break;
        case 'u':
          this.cx = Math.min(this.cols - 1, this.savedCursor.cx);
          this.cy = Math.min(this.rows - 1, this.savedCursor.cy);
          break;
        case 'n':
          if (p(0, 0) === 6 && typeof this.onReply === 'function') {
            this.onReply('\x1b[' + (this.cy + 1) + ';' + (this.cx + 1) + 'R');
          }
          break;
        case 'm':
          this._applySgr(parts.length ? parts : [0]);
          break;
        default:
          break;
      }
    }

    _applySgr(params) {
      for (let i = 0; i < params.length; i++) {
        const code = Number.isFinite(params[i]) ? params[i] : 0;
        if (code === 0) {
          this.fg = null;
          this.bg = null;
          this.flags = 0;
        } else if (code === 1) this.flags |= 1;
        else if (code === 2) this.flags |= 2;
        else if (code === 3) this.flags |= 4;
        else if (code === 4) this.flags |= 8;
        else if (code === 7) this.flags |= 16;
        else if (code === 22) this.flags &= ~3;
        else if (code === 23) this.flags &= ~4;
        else if (code === 24) this.flags &= ~8;
        else if (code === 27) this.flags &= ~16;
        else if (code >= 30 && code <= 37) this.fg = ANSI_16[code - 30];
        else if (code === 39) this.fg = null;
        else if (code >= 40 && code <= 47) this.bg = ANSI_16[code - 40];
        else if (code === 49) this.bg = null;
        else if (code >= 90 && code <= 97) this.fg = ANSI_16[code - 90 + 8];
        else if (code >= 100 && code <= 107) this.bg = ANSI_16[code - 100 + 8];
        else if (code === 38 || code === 48) {
          const isFg = code === 38;
          const mode = params[i + 1];
          if (mode === 5 && i + 2 < params.length) {
            const c = color256(params[i + 2]);
            if (isFg) this.fg = c;
            else this.bg = c;
            i += 2;
          } else if (mode === 2 && i + 4 < params.length) {
            const c = 'rgb(' + (params[i + 2] || 0) + ',' + (params[i + 3] || 0) + ',' + (params[i + 4] || 0) + ')';
            if (isFg) this.fg = c;
            else this.bg = c;
            i += 4;
          }
        }
      }
    }

    getPlainText() {
      const lines = [];
      const all = this.inAlt ? this.grid : this.scrollback.concat(this.grid);
      for (let r = 0; r < all.length; r++) {
        let s = '';
        const row = all[r];
        for (let x = 0; x < row.length; x++) s += row[x].ch;
        lines.push(s.replace(/\s+$/, ''));
      }
      while (lines.length && lines[lines.length - 1] === '') lines.pop();
      return lines.join('\n');
    }
  }

  class TermuxMobileController {
    constructor(opts) {
      this.apiFetch = opts.apiFetch;
      this.buildWsUrl = opts.buildWsUrl;
      this.getWorkspace = opts.getWorkspace;
      this.onPortsDetected = opts.onPortsDetected || function () {};
      this.onToast = opts.onToast || function () {};

      this.mountEl = opts.mountEl;
      this.sessions = [];
      this.activeSessionId = null;
      this.fontSize = Number(window.localStorage.getItem('singularity_termux_font') || 13);
      if (!Number.isFinite(this.fontSize) || this.fontSize < 9 || this.fontSize > 24) this.fontSize = 13;
      this.extraKeysPage = 0;
      this.modCtrl = false;
      this.modAlt = false;
      this.drawerOpen = false;
      this.ubuntuStatus = null;
      this.rafId = null;
      this.dirty = true;
      this.cellW = 8;
      this.cellH = 17;
      this.touchStartY = null;
      this.touchAccum = 0;

      this._buildDom();
      this._wireEvents();
    }

    _buildDom() {
      this.mountEl.innerHTML =
        '<div class="tmx-root">' +
          '<div class="tmx-drawer-scrim is-hidden" id="tmx-drawer-scrim"></div>' +
          '<aside class="tmx-drawer" id="tmx-drawer" aria-label="Termux Sessions">' +
            '<div class="tmx-drawer-head">' +
              '<div class="tmx-drawer-brand">' +
                '<span class="tmx-drawer-title">Singularity Termux</span>' +
                '<span class="tmx-drawer-distro" id="tmx-distro-badge">Ubuntu 24.04 LTS</span>' +
              '</div>' +
              '<button type="button" class="tmx-drawer-icon" id="tmx-drawer-close" aria-label="Close">&#x2715;</button>' +
            '</div>' +
            '<div class="tmx-session-list" id="tmx-session-list"></div>' +
            '<div class="tmx-drawer-tools">' +
              '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-devtools">Install Ubuntu Dev Tools (apt)</button>' +
              '<div class="tmx-drawer-tool-row">' +
                '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-host">+ Host Bash</button>' +
                '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-copy">Copy All</button>' +
              '</div>' +
              '<div class="tmx-drawer-tool-row">' +
                '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-font-dec">Font A-</button>' +
                '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-font-inc">Font A+</button>' +
                '<button type="button" class="tmx-drawer-tool-btn" id="tmx-act-reset">Reset</button>' +
              '</div>' +
            '</div>' +
            '<div class="tmx-drawer-foot">' +
              '<button type="button" class="tmx-foot-btn" id="tmx-btn-kbd">KEYBOARD</button>' +
              '<button type="button" class="tmx-foot-btn" id="tmx-btn-new">NEW SESSION</button>' +
            '</div>' +
          '</aside>' +
          '<div class="tmx-micro-bar">' +
            '<button type="button" class="tmx-micro-btn" id="tmx-btn-drawer" title="Sessions">&#x2630;</button>' +
            '<span class="tmx-micro-title" id="tmx-micro-title">Ubuntu 24.04 LTS · Session 1</span>' +
            '<button type="button" class="tmx-micro-pill" id="tmx-btn-paste" title="Paste clipboard">Paste</button>' +
            '<button type="button" class="tmx-micro-pill" id="tmx-btn-ctrlc" title="Send SIGINT">^C</button>' +
            '<button type="button" class="tmx-micro-btn" id="tmx-btn-new-top" title="New Ubuntu Session">+</button>' +
          '</div>' +
          '<div class="tmx-port-banner is-hidden" id="tmx-port-banner">' +
            '<span id="tmx-port-msg">Server detected on localhost</span>' +
            '<button type="button" class="agy-mini-btn is-accent" id="tmx-port-open">Open Preview</button>' +
          '</div>' +
          '<div class="tmx-screen-wrap" id="tmx-screen-wrap">' +
            '<canvas class="tmx-canvas" id="tmx-canvas"></canvas>' +
            '<textarea id="tmx-ime-input" class="tmx-ime-input" autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false" aria-label="Terminal input"></textarea>' +
          '</div>' +
          '<div class="tmx-extrakeys" id="tmx-extrakeys"></div>' +
        '</div>';

      this.el = {
        drawerScrim: this.mountEl.querySelector('#tmx-drawer-scrim'),
        drawer: this.mountEl.querySelector('#tmx-drawer'),
        drawerClose: this.mountEl.querySelector('#tmx-drawer-close'),
        distroBadge: this.mountEl.querySelector('#tmx-distro-badge'),
        sessionList: this.mountEl.querySelector('#tmx-session-list'),
        microTitle: this.mountEl.querySelector('#tmx-micro-title'),
        btnDrawer: this.mountEl.querySelector('#tmx-btn-drawer'),
        btnPaste: this.mountEl.querySelector('#tmx-btn-paste'),
        btnCtrlC: this.mountEl.querySelector('#tmx-btn-ctrlc'),
        btnNewTop: this.mountEl.querySelector('#tmx-btn-new-top'),
        btnKbd: this.mountEl.querySelector('#tmx-btn-kbd'),
        btnNew: this.mountEl.querySelector('#tmx-btn-new'),
        actDevtools: this.mountEl.querySelector('#tmx-act-devtools'),
        actHost: this.mountEl.querySelector('#tmx-act-host'),
        actCopy: this.mountEl.querySelector('#tmx-act-copy'),
        actFontDec: this.mountEl.querySelector('#tmx-act-font-dec'),
        actFontInc: this.mountEl.querySelector('#tmx-act-font-inc'),
        actReset: this.mountEl.querySelector('#tmx-act-reset'),
        portBanner: this.mountEl.querySelector('#tmx-port-banner'),
        portMsg: this.mountEl.querySelector('#tmx-port-msg'),
        portOpen: this.mountEl.querySelector('#tmx-port-open'),
        screenWrap: this.mountEl.querySelector('#tmx-screen-wrap'),
        canvas: this.mountEl.querySelector('#tmx-canvas'),
        imeInput: this.mountEl.querySelector('#tmx-ime-input'),
        extraKeys: this.mountEl.querySelector('#tmx-extrakeys')
      };

      this.ctx = this.el.canvas.getContext('2d');
      this._renderExtraKeys();
    }

    _renderExtraKeys() {
      const page0 = [
        [
          { label: 'ESC', seq: '\x1b' },
          { label: '/', seq: '/' },
          { label: '-', seq: '-' },
          { label: 'HOME', key: 'Home' },
          { label: '\u25b2', key: 'ArrowUp' },
          { label: 'END', key: 'End' },
          { label: 'PGUP', key: 'PageUp' }
        ],
        [
          { label: 'TAB', seq: '\t' },
          { label: 'CTRL', mod: 'ctrl' },
          { label: 'ALT', mod: 'alt' },
          { label: '\u25c0', key: 'ArrowLeft' },
          { label: '\u25bc', key: 'ArrowDown' },
          { label: '\u25b6', key: 'ArrowRight' },
          { label: 'PGDN', key: 'PageDown' }
        ]
      ];
      const page1 = [
        [
          { label: '~', seq: '~' },
          { label: '|', seq: '|' },
          { label: '\\', seq: '\\' },
          { label: '{', seq: '{' },
          { label: '}', seq: '}' },
          { label: '[', seq: '[' },
          { label: ']', seq: ']' }
        ],
        [
          { label: '^C', act: 'sigint' },
          { label: '^D', seq: '\x04' },
          { label: '^L', seq: '\x0c' },
          { label: '^Z', seq: '\x1a' },
          { label: 'PASTE', act: 'paste' },
          { label: 'A-', act: 'font-' },
          { label: '1/2', act: 'page' }
        ]
      ];
      const rows = this.extraKeysPage === 0 ? page0 : page1;
      // Add subtle page switcher indicator on last key long/alt or corner toggle
      this.el.extraKeys.innerHTML =
        rows.map((row) =>
          '<div class="tmx-ek-row">' +
            row.map((k) => {
              const active = (k.mod === 'ctrl' && this.modCtrl) || (k.mod === 'alt' && this.modAlt);
              return '<button type="button" class="tmx-ek-btn' + (active ? ' is-armed' : '') + '"' +
                (k.seq != null ? ' data-seq="' + encodeURIComponent(k.seq) + '"' : '') +
                (k.key ? ' data-key="' + k.key + '"' : '') +
                (k.mod ? ' data-mod="' + k.mod + '"' : '') +
                (k.act ? ' data-act="' + k.act + '"' : '') +
                '>' + k.label + '</button>';
            }).join('') +
            '<button type="button" class="tmx-ek-btn tmx-ek-more" data-act="page" title="More Termux keys">' +
              (this.extraKeysPage === 0 ? '\u2026' : '\u21a9') +
            '</button>' +
          '</div>'
        ).join('');
    }

    _wireEvents() {
      this.el.btnDrawer.addEventListener('click', () => this.setDrawerOpen(!this.drawerOpen));
      this.el.drawerClose.addEventListener('click', () => this.setDrawerOpen(false));
      this.el.drawerScrim.addEventListener('click', () => this.setDrawerOpen(false));
      this.el.btnNewTop.addEventListener('click', () => this.createSession('ubuntu'));
      this.el.btnNew.addEventListener('click', () => { this.setDrawerOpen(false); this.createSession('ubuntu'); });
      this.el.actHost.addEventListener('click', () => { this.setDrawerOpen(false); this.createSession('host'); });
      this.el.btnKbd.addEventListener('click', () => { this.setDrawerOpen(false); this.focusInput(); });
      this.el.btnCtrlC.addEventListener('click', () => this.sendSigint());
      this.el.btnPaste.addEventListener('click', () => this.pasteClipboard());
      this.el.actDevtools.addEventListener('click', () => {
        this.setDrawerOpen(false);
        this.sendCommand('ubuntu-devtools');
      });
      this.el.actCopy.addEventListener('click', () => {
        this.setDrawerOpen(false);
        const s = this.getActiveSession();
        const text = s ? s.screen.getPlainText() : '';
        if (navigator.clipboard && text) {
          navigator.clipboard.writeText(text).then(() => this.onToast('Output terminal disalin.', false)).catch(() => {});
        }
      });
      this.el.actFontDec.addEventListener('click', () => this.adjustFontSize(-1));
      this.el.actFontInc.addEventListener('click', () => this.adjustFontSize(1));
      this.el.actReset.addEventListener('click', () => {
        this.setDrawerOpen(false);
        const s = this.getActiveSession();
        if (s) { s.screen.reset(); this.sendInput('\x0c'); this.schedulePaint(); }
      });

      this.el.sessionList.addEventListener('click', (e) => {
        const kill = e.target.closest('[data-kill-sid]');
        if (kill) {
          e.stopPropagation();
          this.closeSession(kill.getAttribute('data-kill-sid'));
          return;
        }
        const pick = e.target.closest('[data-pick-sid]');
        if (pick) {
          this.switchSession(pick.getAttribute('data-pick-sid'));
          this.setDrawerOpen(false);
        }
      });

      this.el.extraKeys.addEventListener('pointerdown', (e) => {
        const btn = e.target.closest('.tmx-ek-btn');
        if (!btn) return;
        e.preventDefault(); // Keep Android keyboard open!
        const mod = btn.getAttribute('data-mod');
        if (mod === 'ctrl') {
          this.modCtrl = !this.modCtrl;
          this._renderExtraKeys();
          return;
        }
        if (mod === 'alt') {
          this.modAlt = !this.modAlt;
          this._renderExtraKeys();
          return;
        }
        const act = btn.getAttribute('data-act');
        if (act === 'page') {
          this.extraKeysPage = this.extraKeysPage === 0 ? 1 : 0;
          this._renderExtraKeys();
          return;
        }
        if (act === 'sigint') { this.sendSigint(); return; }
        if (act === 'paste') { this.pasteClipboard(); return; }
        if (act === 'font-') { this.adjustFontSize(-1); return; }

        const key = btn.getAttribute('data-key');
        if (key) {
          this._sendSpecialKey(key);
          return;
        }
        const seq = btn.getAttribute('data-seq');
        if (seq != null) {
          this._sendWithModifiers(decodeURIComponent(seq));
        }
      });

      // Focus mobile keyboard on tap; support touch drag scrollback like native Termux
      this.el.screenWrap.addEventListener('touchstart', (e) => {
        if (e.touches.length === 1) {
          this.touchStartY = e.touches[0].clientY;
          this.touchAccum = 0;
        }
      }, { passive: true });

      this.el.screenWrap.addEventListener('touchmove', (e) => {
        if (e.touches.length !== 1 || this.touchStartY == null) return;
        const dy = e.touches[0].clientY - this.touchStartY;
        this.touchStartY = e.touches[0].clientY;
        this.touchAccum += dy;
        const lines = Math.trunc(this.touchAccum / Math.max(12, this.cellH));
        if (lines !== 0) {
          this.touchAccum -= lines * Math.max(12, this.cellH);
          const s = this.getActiveSession();
          if (s && !s.screen.inAlt) {
            s.screen.scrollOffset = Math.max(0, Math.min(s.screen.scrollback.length, s.screen.scrollOffset + lines));
            this.schedulePaint();
          }
        }
      }, { passive: true });

      this.el.screenWrap.addEventListener('wheel', (e) => {
        const s = this.getActiveSession();
        if (!s || s.screen.inAlt) return;
        e.preventDefault();
        const delta = e.deltaY < 0 ? 3 : -3;
        s.screen.scrollOffset = Math.max(0, Math.min(s.screen.scrollback.length, s.screen.scrollOffset + delta));
        this.schedulePaint();
      }, { passive: false });

      this.el.screenWrap.addEventListener('click', () => this.focusInput());

      // Keyboard input handling (supports both Android IME composition and hardware keyboards)
      this.el.imeInput.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          this._sendWithModifiers('\r');
          this.el.imeInput.value = '';
          return;
        }
        if (e.key === 'Backspace') {
          e.preventDefault();
          this.sendInput('\x7f');
          return;
        }
        if (e.key === 'Tab') {
          e.preventDefault();
          this.sendInput('\t');
          return;
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          this.sendInput('\x1b');
          return;
        }
        if (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown', 'Delete'].includes(e.key)) {
          e.preventDefault();
          this._sendSpecialKey(e.key);
          return;
        }
        if ((e.ctrlKey || this.modCtrl) && e.key.length === 1) {
          e.preventDefault();
          this.modCtrl = true;
          this._sendWithModifiers(e.key);
          this.el.imeInput.value = '';
          return;
        }
        if ((e.altKey || this.modAlt) && e.key.length === 1) {
          e.preventDefault();
          this.modAlt = true;
          this._sendWithModifiers(e.key);
          this.el.imeInput.value = '';
        }
      });

      this.el.imeInput.addEventListener('input', () => {
        const val = this.el.imeInput.value;
        if (!val) return;
        this.el.imeInput.value = '';
        this._sendWithModifiers(val);
      });

      this.el.imeInput.addEventListener('paste', (e) => {
        const text = (e.clipboardData && e.clipboardData.getData('text/plain')) || '';
        if (!text) return;
        e.preventDefault();
        this._sendPaste(text);
      });

      if (typeof ResizeObserver === 'function') {
        this.resizeObserver = new ResizeObserver(() => this.measureAndResize());
        this.resizeObserver.observe(this.el.screenWrap);
      }
      window.addEventListener('resize', () => this.measureAndResize());
    }

    setDrawerOpen(open) {
      this.drawerOpen = Boolean(open);
      this.el.drawer.classList.toggle('is-open', this.drawerOpen);
      this.el.drawerScrim.classList.toggle('is-hidden', !this.drawerOpen);
      if (this.drawerOpen) this._renderSessionList();
    }

    focusInput() {
      try { this.el.imeInput.focus({ preventScroll: true }); } catch (_) {}
    }

    adjustFontSize(delta) {
      this.fontSize = Math.max(9, Math.min(22, this.fontSize + delta));
      try { window.localStorage.setItem('singularity_termux_font', String(this.fontSize)); } catch (_) {}
      this.measureAndResize();
      this.schedulePaint();
    }

    getActiveSession() {
      return this.sessions.find((s) => s.id === this.activeSessionId) || this.sessions[0] || null;
    }

    getSessionsCount() {
      return Array.isArray(this.sessions) ? this.sessions.length : 0;
    }

    async ensureReadyAndOpen() {
      this.measureAndResize();
      await this._refreshUbuntuStatus();
      if (this.sessions.length === 0) {
        await this.createSession('ubuntu');
      } else {
        this.schedulePaint();
      }
    }

    async _refreshUbuntuStatus() {
      try {
        const resp = await this.apiFetch('/api/ubuntu/status', { method: 'GET' });
        if (resp.ok) {
          this.ubuntuStatus = await resp.json();
          if (this.el.distroBadge) {
            this.el.distroBadge.textContent = this.ubuntuStatus.ready
              ? 'Ubuntu 24.04 LTS'
              : (this.ubuntuStatus.state === 'extracting' ? 'Unpacking Ubuntu…' : 'Host Bash');
          }
        }
      } catch (_) {}
      return this.ubuntuStatus;
    }

    async createSession(shellMode) {
      const idx = this.sessions.length + 1;
      const localId = 'tmx-' + Date.now().toString(36) + '-' + idx;
      const dims = this._computeDims();
      const screen = new VtScreen(dims.cols, dims.rows, 2000);
      const sess = {
        id: localId,
        remoteId: null,
        label: 'Session ' + idx,
        shellMode: shellMode || 'ubuntu',
        shellLabel: shellMode === 'host' ? 'Host Bash' : 'Ubuntu 24.04 LTS',
        title: '',
        screen,
        ws: null,
        alive: true
      };
      screen.onTitle = (title) => {
        sess.title = title;
        this._updateHeader();
        if (this.drawerOpen) this._renderSessionList();
      };
      screen.onReply = (reply) => {
        if (sess.ws && sess.ws.readyState === WebSocket.OPEN) {
          sess.ws.send(JSON.stringify({ type: 'input', data: reply }));
        }
      };

      this.sessions.push(sess);
      this.activeSessionId = localId;
      this._updateHeader();
      this._renderSessionList();
      this.schedulePaint();

      // If Ubuntu rootfs is still staging or unpacking on first launch, wait & trigger setup
      // cleanly so Terminal always lands inside Ubuntu 24.04 LTS (`sudo apt`, `ls`, etc.).
      if (sess.shellMode !== 'host') {
        let st = await this._refreshUbuntuStatus();
        if (st && !st.ready && st.proot_available) {
          if (!st.tarball_present && st.state !== 'extracting') {
            screen.write('\x1b[1;36m[*] Staging Ubuntu 24.04 LTS (Noble Numbat) archive...\x1b[0m\r\n');
            this.schedulePaint();
            for (let attempt = 0; attempt < 24; attempt++) {
              await new Promise((r) => window.setTimeout(r, 600));
              st = await this._refreshUbuntuStatus();
              if (!st || st.ready || st.tarball_present || st.state === 'extracting') break;
            }
          }
          if (st && !st.ready && (st.tarball_present || st.state === 'extracting' || st.state === 'pending')) {
            screen.write('\x1b[1;36m[*] Extracting Ubuntu 24.04 LTS rootfs (first run only, ~10s)...\x1b[0m\r\n');
            this.schedulePaint();
            try {
              const setupResp = await this.apiFetch('/api/ubuntu/setup', { method: 'POST' });
              const setupData = await setupResp.json().catch(() => ({}));
              st = await this._refreshUbuntuStatus();
              if (st && st.ready) {
                screen.write('\x1b[1;32m[OK] Ubuntu 24.04 LTS ready!\x1b[0m\r\n\r\n');
              } else if (setupData && (setupData.error || setupData.message)) {
                screen.write('\x1b[1;33m[Note] ' + String(setupData.error || setupData.message) + '\x1b[0m\r\n');
              }
              this.schedulePaint();
            } catch (_) {}
          }
        }
      }

      const sid = 'term-' + Date.now().toString(36) + Math.random().toString(36).slice(2, 5);
      try {
        const resp = await this.apiFetch('/api/pty/sessions', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            session_id: sid,
            cwd: this.getWorkspace() || undefined,
            cols: dims.cols,
            rows: dims.rows,
            shell_mode: sess.shellMode
          })
        });
        const info = await resp.json().catch(() => ({}));
        if (!resp.ok) {
          screen.write('\x1b[1;31m[Error] ' + (info.message || ('HTTP ' + resp.status)) + '\x1b[0m\r\n');
          sess.alive = false;
          this.schedulePaint();
          return sess;
        }
        sess.remoteId = info.session_id || sid;
        sess.shellLabel = info.shell === 'ubuntu-24.04' ? 'Ubuntu 24.04 LTS' : 'Host Bash';
        this._updateHeader();
        if (this.el.distroBadge) this.el.distroBadge.textContent = sess.shellLabel;

        const ws = new WebSocket(this.buildWsUrl('/ws/pty/' + encodeURIComponent(sess.remoteId), { replay: 'true' }));
        ws.binaryType = 'arraybuffer';
        sess.ws = ws;
        const decoder = new TextDecoder('utf-8', { fatal: false });
        ws.onopen = () => {
          const d = this._computeDims();
          ws.send(JSON.stringify({ type: 'resize', cols: d.cols, rows: d.rows }));
        };
        ws.onmessage = (evt) => {
          if (evt.data instanceof ArrayBuffer) {
            const chunk = decoder.decode(evt.data, { stream: true });
            if (chunk) {
              screen.scrollOffset = 0;
              screen.write(chunk);
              this.schedulePaint();
              this.onPortsDetected(chunk);
            }
            return;
          }
          try {
            const msg = JSON.parse(evt.data);
            if (msg.type === 'exit') {
              sess.alive = false;
              screen.write('\r\n\x1b[0;90m[Process completed (code ' + (msg.exit_code == null ? '?' : msg.exit_code) + ') — press + for new session]\x1b[0m\r\n');
              this.schedulePaint();
              if (this.drawerOpen) this._renderSessionList();
            }
          } catch (_) {}
        };
        ws.onclose = () => {
          if (sess.ws === ws) sess.ws = null;
        };
      } catch (err) {
        screen.write('\x1b[1;31m[Connection error] ' + err.message + '\x1b[0m\r\n');
        sess.alive = false;
        this.schedulePaint();
      }
      return sess;
    }

    switchSession(localId) {
      if (this.sessions.some((s) => s.id === localId)) {
        this.activeSessionId = localId;
        this._updateHeader();
        this._renderSessionList();
        this.measureAndResize();
        this.schedulePaint();
      }
    }

    async closeSession(localId) {
      const idx = this.sessions.findIndex((s) => s.id === localId);
      if (idx < 0) return;
      const [sess] = this.sessions.splice(idx, 1);
      if (sess.ws) { try { sess.ws.close(); } catch (_) {} }
      if (sess.remoteId) {
        try { await this.apiFetch('/api/pty/sessions/' + encodeURIComponent(sess.remoteId), { method: 'DELETE' }); } catch (_) {}
      }
      if (this.sessions.length === 0) {
        await this.createSession('ubuntu');
      } else {
        this.activeSessionId = this.sessions[Math.max(0, idx - 1)].id;
        this._updateHeader();
        this._renderSessionList();
        this.schedulePaint();
      }
    }

    _updateHeader() {
      const s = this.getActiveSession();
      if (!s) return;
      const title = s.title || (s.shellLabel + ' · ' + s.label);
      this.el.microTitle.textContent = title;
    }

    _renderSessionList() {
      this.el.sessionList.innerHTML = this.sessions.map((s) => {
        const active = s.id === this.activeSessionId;
        const sub = s.title || s.shellLabel;
        return (
          '<div class="tmx-sess-item' + (active ? ' is-active' : '') + '" data-pick-sid="' + s.id + '">' +
            '<div class="tmx-sess-meta">' +
              '<span class="tmx-sess-name">' + s.label + (s.alive ? '' : ' (exited)') + '</span>' +
              '<span class="tmx-sess-sub">' + sub.replace(/[<>&"]/g, '') + '</span>' +
            '</div>' +
            '<button type="button" class="tmx-sess-kill" data-kill-sid="' + s.id + '" title="Close">&#x2715;</button>' +
          '</div>'
        );
      }).join('');
    }

    _sendSpecialKey(key) {
      const s = this.getActiveSession();
      const app = Boolean(s && s.screen.appCursorKeys);
      let seq = '';
      if (key === 'ArrowUp') seq = app ? '\x1bOA' : '\x1b[A';
      else if (key === 'ArrowDown') seq = app ? '\x1bOB' : '\x1b[B';
      else if (key === 'ArrowRight') seq = app ? '\x1bOC' : '\x1b[C';
      else if (key === 'ArrowLeft') seq = app ? '\x1bOD' : '\x1b[D';
      else if (key === 'Home') seq = '\x1b[H';
      else if (key === 'End') seq = '\x1b[F';
      else if (key === 'PageUp') seq = '\x1b[5~';
      else if (key === 'PageDown') seq = '\x1b[6~';
      else if (key === 'Delete') seq = '\x1b[3~';
      if (seq) this.sendInput(seq);
    }

    _sendWithModifiers(text) {
      if (!text) return;
      let out = text;
      const hadCtrl = this.modCtrl;
      const hadAlt = this.modAlt;
      if (hadCtrl || hadAlt) {
        this.modCtrl = false;
        this.modAlt = false;
        this._renderExtraKeys();
      }
      if (hadCtrl && text.length === 1) {
        const up = text.toUpperCase().charCodeAt(0);
        if (up >= 64 && up <= 95) {
          out = String.fromCharCode(up - 64);
          if (out === '\x03') {
            this.sendSigint();
            return;
          }
        }
      }
      if (hadAlt) out = '\x1b' + out;
      this.sendInput(out);
    }

    _sendPaste(text) {
      const s = this.getActiveSession();
      const payload = (s && s.screen.bracketedPaste) ? ('\x1b[200~' + text + '\x1b[201~') : text;
      this.sendInput(payload);
    }

    async pasteClipboard() {
      try {
        if (navigator.clipboard && typeof navigator.clipboard.readText === 'function') {
          const text = await navigator.clipboard.readText();
          if (text) this._sendPaste(text);
          else this.onToast('Clipboard kosong.', false);
        }
      } catch (_) {
        this.onToast('Gunakan paste dari keyboard untuk menempel teks.', false);
      }
    }

    sendInput(data) {
      const s = this.getActiveSession();
      if (!s || !s.ws || s.ws.readyState !== WebSocket.OPEN) return;
      s.screen.scrollOffset = 0;
      s.ws.send(JSON.stringify({ type: 'input', data }));
      this.schedulePaint();
    }

    sendSigint() {
      const s = this.getActiveSession();
      if (!s || !s.ws || s.ws.readyState !== WebSocket.OPEN) return;
      s.ws.send(JSON.stringify({ type: 'signal', signal: 'SIGINT' }));
      s.ws.send(JSON.stringify({ type: 'input', data: '\x03' }));
    }

    async sendCommand(cmd) {
      await this.ensureReadyAndOpen();
      const s = this.getActiveSession();
      if (!s) return;
      const trySend = () => {
        if (s.ws && s.ws.readyState === WebSocket.OPEN) {
          s.ws.send(JSON.stringify({ type: 'input', data: cmd + '\r' }));
        }
      };
      if (s.ws && s.ws.readyState === WebSocket.OPEN) trySend();
      else window.setTimeout(trySend, 320);
    }

    getActiveSessionId() {
      const s = this.getActiveSession();
      return s ? s.remoteId : null;
    }

    showDetectedPort(port, label) {
      this.el.portMsg.textContent = label || ('Server terdeteksi di localhost:' + port);
      this.el.portBanner.classList.remove('is-hidden');
      this.el.portOpen.setAttribute('data-tmx-port', String(port));
    }

    _computeDims() {
      const wrap = this.el.screenWrap;
      const w = Math.max(200, (wrap ? wrap.clientWidth : 340) - 12);
      const h = Math.max(120, (wrap ? wrap.clientHeight : 320) - 8);
      this.ctx.font = this.fontSize + 'px ui-monospace, "JetBrains Mono", Menlo, Consolas, monospace';
      this.cellW = Math.max(6, Math.ceil(this.ctx.measureText('W').width));
      this.cellH = Math.max(12, Math.ceil(this.fontSize * 1.32));
      return {
        cols: Math.max(24, Math.floor(w / this.cellW)),
        rows: Math.max(8, Math.floor(h / this.cellH))
      };
    }

    measureAndResize() {
      const wrap = this.el.screenWrap;
      if (!wrap || wrap.clientWidth < 40 || wrap.clientHeight < 40) return;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const w = wrap.clientWidth;
      const h = wrap.clientHeight;
      if (this.el.canvas.width !== Math.floor(w * dpr) || this.el.canvas.height !== Math.floor(h * dpr)) {
        this.el.canvas.width = Math.floor(w * dpr);
        this.el.canvas.height = Math.floor(h * dpr);
        this.el.canvas.style.width = w + 'px';
        this.el.canvas.style.height = h + 'px';
      }
      const dims = this._computeDims();
      const s = this.getActiveSession();
      if (s && s.screen.resize(dims.cols, dims.rows)) {
        if (s.ws && s.ws.readyState === WebSocket.OPEN) {
          s.ws.send(JSON.stringify({ type: 'resize', cols: dims.cols, rows: dims.rows }));
        }
      }
      this.schedulePaint();
    }

    schedulePaint() {
      this.dirty = true;
      if (this.rafId) return;
      this.rafId = requestAnimationFrame(() => {
        this.rafId = null;
        if (this.dirty) {
          this.dirty = false;
          this._paint();
        }
      });
    }

    _paint() {
      const s = this.getActiveSession();
      const ctx = this.ctx;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const w = this.el.canvas.width / dpr;
      const h = this.el.canvas.height / dpr;
      if (w <= 0 || h <= 0) return;

      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.fillStyle = DEFAULT_BG;
      ctx.fillRect(0, 0, w, h);

      if (!s) {
        ctx.restore();
        return;
      }

      const scr = s.screen;
      const padX = 6;
      const padY = 4;
      const cw = this.cellW;
      const ch = this.cellH;
      const baseFont = this.fontSize + 'px ui-monospace, "JetBrains Mono", Menlo, Consolas, monospace';
      const boldFont = '700 ' + baseFont;
      ctx.textBaseline = 'top';

      let viewRows;
      if (scr.inAlt || scr.scrollOffset === 0) {
        viewRows = scr.grid;
      } else {
        const combined = scr.scrollback.concat(scr.grid);
        const end = Math.max(scr.rows, combined.length - scr.scrollOffset);
        const start = Math.max(0, end - scr.rows);
        viewRows = combined.slice(start, end);
      }

      for (let y = 0; y < viewRows.length; y++) {
        const row = viewRows[y];
        if (!row) continue;
        const py = padY + y * ch;
        for (let x = 0; x < row.length; x++) {
          const cell = row[x];
          if (!cell) continue;
          const inverse = (cell.flags & 16) !== 0;
          const fg = inverse ? (cell.bg || DEFAULT_BG) : (cell.fg || DEFAULT_FG);
          const bg = inverse ? (cell.fg || DEFAULT_FG) : cell.bg;
          const px = padX + x * cw;

          if (bg && bg !== DEFAULT_BG) {
            ctx.fillStyle = bg;
            ctx.fillRect(px, py, cw + 0.5, ch);
          }
          if (cell.ch && cell.ch !== ' ') {
            ctx.font = (cell.flags & 1) ? boldFont : baseFont;
            ctx.fillStyle = fg;
            ctx.globalAlpha = (cell.flags & 2) ? 0.62 : 1;
            ctx.fillText(cell.ch, px, py + 1);
            if (cell.flags & 8) {
              ctx.fillRect(px, py + ch - 2, cw, 1);
            }
          }
        }
      }
      ctx.globalAlpha = 1;

      // Crisp Termux block cursor
      if (scr.cursorVisible && scr.scrollOffset === 0 && scr.cy < scr.rows && scr.cx < scr.cols) {
        const px = padX + scr.cx * cw;
        const py = padY + scr.cy * ch;
        ctx.fillStyle = CURSOR_BG;
        ctx.fillRect(px, py, cw, ch);
        const under = scr.grid[scr.cy] && scr.grid[scr.cy][scr.cx];
        if (under && under.ch && under.ch !== ' ') {
          ctx.font = baseFont;
          ctx.fillStyle = '#000000';
          ctx.fillText(under.ch, px, py + 1);
        }
      }

      // Subtle scrollback indicator pill in top-right when scrolled up
      if (!scr.inAlt && scr.scrollOffset > 0) {
        const tag = '+' + scr.scrollOffset;
        ctx.font = '600 11px -apple-system, sans-serif';
        const tw = ctx.measureText(tag).width + 12;
        ctx.fillStyle = 'rgba(255,255,255,0.16)';
        ctx.fillRect(w - tw - 8, 6, tw, 18);
        ctx.fillStyle = '#ffffff';
        ctx.fillText(tag, w - tw - 2, 9);
      }

      ctx.restore();
    }
  }

  window.SingularityTermux = TermuxMobileController;
})();
