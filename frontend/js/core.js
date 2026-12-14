// Shared helpers, app state, auth, navigation, messages and modals.
// Feature files add their methods to `app` with Object.assign; index.html
// loads this file first and calls app.init() after the last one.

// Escape a value for safe interpolation into HTML (text or quoted attribute).
function esc(text) {
    return (text == null ? '' : String(text)).replace(/[&<>"']/g, ch => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
    }[ch]));
}

const KEY_STORAGE = 'tftimer.apiKey';

// The one fetch helper. Returns the parsed JSON body (or the raw text if
// the body is not JSON). On a non-2xx response throws an Error whose
// message is the server's `error` field, else the body text, else
// `HTTP <status>`.
// With opts.withTotal, resolves to { data, total } where total is the
// X-Total-Count response header (a number, or null when absent).
async function api(url, opts) {
    opts = Object.assign({}, opts);
    const withTotal = opts.withTotal;
    delete opts.withTotal;
    const key = localStorage.getItem(KEY_STORAGE);
    if (key) opts.headers = Object.assign({}, opts.headers, { Authorization: `Bearer ${key}` });
    const res = await fetch(url, opts);
    const text = await res.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch (_) { data = null; }
    if (res.status === 401 && key) {
        localStorage.removeItem(KEY_STORAGE);
        app.me = null;
        app.applyAuth();
        throw new Error('Your key is no longer valid. Sign in again.');
    }
    if (!res.ok) {
        const msg = (data && typeof data === 'object' && data.error) || text.trim() || `HTTP ${res.status}`;
        throw new Error(msg);
    }
    const body = data !== null ? data : text;
    if (withTotal) {
        const t = res.headers.get('X-Total-Count');
        return { data: body, total: t === null ? null : Number(t) };
    }
    return body;
}

const pad2 = n => String(n).padStart(2, '0');

// Local calendar date as YYYY-MM-DD (never toISOString(): that is UTC).
function localDate(d = new Date()) {
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
}

// Local "YYYY-MM-DD HH:MM:SS", comparable with the server's timestamps.
function localDateTime(d = new Date()) {
    return `${localDate(d)} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
}

// Parse the server's local "YYYY-MM-DD HH:MM:SS" timestamp explicitly
// (new Date(string) is implementation-defined for this shape). Also takes a
// bare date. Returns null when the text is not a timestamp.
function parseTimestamp(text) {
    const m = /^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2})(?::(\d{2}))?)?$/.exec(String(text == null ? '' : text).trim());
    if (!m) return null;
    const d = new Date(+m[1], +m[2] - 1, +m[3], +(m[4] || 0), +(m[5] || 0), +(m[6] || 0));
    return isNaN(d.getTime()) ? null : d;
}

// Display text for a server timestamp; falls back to the raw text.
function formatTimestamp(text) {
    const d = parseTimestamp(text);
    return d ? d.toLocaleString() : String(text == null ? '' : text);
}

// toFixed that shows a dash instead of throwing/NaN for null, undefined or non-numbers.
function fixed(value, digits) {
    const n = typeof value === 'number' ? value : (value == null || value === '' ? NaN : Number(value));
    return Number.isFinite(n) ? n.toFixed(digits) : '–';
}

// Elo change as text ("+1.25", "-0.50", "0.00", "–" when not a number).
function eloDeltaText(delta) {
    return (delta > 0 ? '+' : '') + fixed(delta, 2);
}

// Colour class for an Elo change (up / down / flat).
function eloDeltaClass(delta) {
    return delta > 0 ? 'up' : (delta < 0 ? 'down' : 'flat');
}

// The one Elo-delta renderer; parens wraps the text as "(+1.25)".
function eloDeltaHtml(delta, parens) {
    const text = eloDeltaText(delta);
    return `<span class="delta ${eloDeltaClass(delta)}">${parens ? `(${text})` : text}</span>`;
}

// The one list behind every Range <select>.
const RANGE_OPTIONS = [
    ['', 'All Time'],
    ['this-month', 'This Month'],
    ['this-year', 'This Year'],
    ['past-30', 'Last 30 Days'],
    ['past-7', 'Last 7 Days']
];

// Build "path?a=1&b=2" from a params object, skipping empty values
// (null, undefined, '' and false). No "?" when nothing is left.
function statsUrl(path, params) {
    const qs = new URLSearchParams();
    Object.entries(params || {}).forEach(([k, v]) => {
        if (v !== null && v !== undefined && v !== '' && v !== false) qs.append(k, String(v));
    });
    const text = qs.toString();
    return text ? `${path}?${text}` : path;
}

// One stat tile for the player modal / daily summary. cls: colour and size modifiers.
function tileHtml(value, label, cls) {
    return `<div class="tile ${cls || ''}"><div class="tile-value">${value}</div><div class="tile-label">${label}</div></div>`;
}

// JSON request helper for bodies: api(url, jsonOpts('POST', payload)).
function jsonOpts(method, payload) {
    return {
        method,
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
    };
}

const app = {
    currentView: 'create',
    me: null,                   // null (anonymous) or {id, name, role, player_id}
    sessions: [],
    currentSessionMatches: [],  // Store matches for current session modal
    competitions: [],           // Seasons and tournaments, newest first
    players: [],                // Last /players response (kept for the chip list)
    currentSession: null,       // Session open in the modal
    _seq: {},                   // Per-key request counters (see startRequest)
    _timers: {},                // Per-element success-message timers
    _detailToken: 0,            // Bumped whenever the session modal opens or closes

    // Show the running server's version next to the title.
    async loadVersion() {
        try {
            const { version } = await api('/version');
            document.getElementById('app-version').textContent = `v${version}`;
        } catch (err) {
            console.error('Failed to load version:', err);
        }
    },

    // ------------------------------------------------ authentication
    async loadMe() {
        this.me = null;
        if (localStorage.getItem(KEY_STORAGE)) {
            try {
                this.me = await api('/auth/me');
            } catch (err) {
                console.error('Failed to load identity:', err);
            }
        }
        this.applyAuth();
    },

    applyAuth() {
        const cls = !this.me ? 'auth-anon' : (this.me.role === 'admin' ? 'auth-admin' : 'auth-user');
        document.body.classList.remove('auth-anon', 'auth-user', 'auth-admin');
        document.body.classList.add(cls);
        document.getElementById('auth-signin').classList.toggle('hidden', !!this.me);
        document.getElementById('auth-signedin').classList.toggle('hidden', !this.me);
        document.getElementById('auth-user-text').innerHTML = this.me
            ? `Signed in as <strong>${esc(this.me.name)}</strong> (${esc(this.me.role)})` : '';
        // A hidden tab must not stay on screen after signing out / expiry.
        if (cls !== 'auth-admin') document.getElementById('admin-key-shown').innerHTML = '';
        if (this.currentView === 'admin' && cls !== 'auth-admin') this.show('sessions');
        if (this.currentView === 'create' && cls === 'auth-anon') this.show('sessions');
    },

    async signIn(e) {
        e.preventDefault();
        const input = document.getElementById('auth-key-input');
        const key = input.value.trim();
        const errEl = document.getElementById('auth-error');
        errEl.classList.add('hidden');
        if (!key) return;
        try {
            const res = await fetch('/auth/me', { headers: { Authorization: `Bearer ${key}` } });
            const text = await res.text();
            let data = null;
            try { data = JSON.parse(text); } catch (_) { /* not JSON */ }
            if (!res.ok) throw new Error((data && data.error) || text.trim() || `HTTP ${res.status}`);
            localStorage.setItem(KEY_STORAGE, key);
            this.me = data;
            input.value = '';
            this.applyAuth();
            this.refreshAfterAuthChange();
        } catch (err) {
            errEl.textContent = err.message;
            errEl.classList.remove('hidden');
        }
    },

    signOut() {
        localStorage.removeItem(KEY_STORAGE);
        this.me = null;
        this.applyAuth();
        this.refreshAfterAuthChange();
    },

    // Match edit/delete buttons depend on who is signed in.
    refreshAfterAuthChange() {
        this.closeSessionModal();
        if (this.currentView === 'sessions') this.loadSessions();
        if (this.currentView === 'events') this.loadEventsView();
    },

    canModifyMatch(match) {
        if (!this.me) return false;
        if (this.me.role === 'admin') return true;
        return !!(match.entered_by && match.entered_by.id === this.me.id);
    },

    async init() {
        // Set the initial view synchronously, BEFORE any async work. Otherwise
        // the later `show('create')` (after `await loadSessions()`) can run
        // AFTER the user has already clicked a tab (e.g. Stats) and silently
        // override/hide it, making the tab appear to show nothing.
        document.querySelectorAll('select.range-select').forEach(sel => {
            sel.innerHTML = RANGE_OPTIONS.map(([v, t]) => `<option value="${v}">${t}</option>`).join('');
        });
        this.show('create');
        // Delegated listeners (names come from data-name, never inline JS).
        // Player chips: click on the chip = Team 1, right-click = Team 2,
        // and the explicit +1 / +2 buttons work for touch and keyboard.
        const chips = document.getElementById('existing-players-container');
        chips.addEventListener('click', e => {
            const chip = e.target.closest('.player-chip[data-name]');
            if (!chip) return;
            const btn = e.target.closest('.chip-add');
            const team = btn ? Number(btn.dataset.team) : 1;
            this.addPlayerToTeam(team, chip.dataset.name);
            if (btn) this.focusChipButton(chip.dataset.name, team);
        });
        chips.addEventListener('contextmenu', e => {
            const chip = e.target.closest('.player-chip[data-name]');
            if (!chip) return;
            e.preventDefault();
            this.addPlayerToTeam(2, chip.dataset.name);
        });
        // Session cards are role="button": click, Enter and Space open them.
        const sessionList = document.getElementById('sessions-list');
        const openCard = e => {
            const card = e.target.closest('.session-card[data-session-id]');
            if (card) this.showSessionDetail(Number(card.dataset.sessionId));
        };
        sessionList.addEventListener('click', openCard);
        sessionList.addEventListener('keydown', e => {
            if (e.key === 'Enter' || e.key === ' ') {
                if (!e.target.closest('.session-card[data-session-id]')) return;
                e.preventDefault();
                openCard(e);
            }
        });
        // Team pickers re-render their buttons, so one document listener.
        document.addEventListener('click', e => {
            const chip = e.target.closest('[data-picker-move]');
            if (chip) this.movePickerPlayer(chip.dataset.pickerMove, chip.dataset.team, Number(chip.dataset.index));
            const player = e.target.closest('[data-player-id]');
            if (player) this.showPlayerDetail(Number(player.dataset.playerId), e);
        });
        // Escape closes the topmost open modal.
        document.addEventListener('keydown', e => {
            if (e.key !== 'Escape') return;
            if (this.isModalOpen('player-modal')) this.closePlayerModal();
            else if (this.isModalOpen('session-modal')) this.closeSessionModal();
        });
        this.loadVersion();
        await this.loadMe();
        await this.loadCompetitions();
        await this.loadSessions();
        await this.loadPlayers();
        // Populate the always-visible global stats card on load.
        this.loadGlobalStats();
    },

    show(view) {
        if (this.ev) this.ev.key = null;
        document.querySelectorAll('.nav button').forEach(b => b.classList.remove('active'));
        document.querySelectorAll('.nav button').forEach(b => {
            if (b.getAttribute('onclick').includes(view)) b.classList.add('active');
        });

        document.querySelectorAll('.nav button').forEach(b => {
            const v = b.getAttribute('onclick').match(/show\('([^']+)'/)?.[1];
            if (v) document.getElementById(v).classList.add('hidden');
        });
        document.getElementById(view).classList.remove('hidden');

        this.currentView = view;

        if (view === 'sessions') this.loadSessions();
        if (view === 'stats') {
            this.loadStats();
            this.loadTeamStats();
        }
        if (view === 'competitions') this.loadCompetitionsView();
        if (view === 'admin') this.loadAdminView();
        if (view === 'teams') this.loadTeamsView();
        if (view === 'events') this.loadEventsView();
        if (view === 'daily') {
            // Default to today (local date) only when no date is chosen yet.
            const dateInput = document.getElementById('daily-date');
            if (!dateInput.value) dateInput.value = localDate();
            this.loadDailySummary();
        }
    },

    esc(text) {
        return esc(text);
    },

    showError(id, msg) {
        const el = document.getElementById(id);
        if (el && msg) {
            el.textContent = msg;
            el.classList.remove('hidden');
        }
    },

    // Hide the errors inside one view/section only (never the whole page).
    clearErrors(root) {
        if (!root) return;
        root.querySelectorAll('.error').forEach(el => this.clearMessage(el.id, el));
    },

    // Hide and empty one message element (error or success) by id.
    clearMessage(id, el) {
        el = el || document.getElementById(id);
        if (!el) return;
        if (el.id && this._timers[el.id]) {
            clearTimeout(this._timers[el.id]);
            delete this._timers[el.id];
        }
        el.textContent = '';
        el.classList.add('hidden');
    },

    // Show a success message in an existing element and hide it after 3s.
    // A newer message cancels the previous timer, so it is never cut short.
    showSuccess(id, msg) {
        const el = document.getElementById(id);
        if (!el) return;
        clearTimeout(this._timers[id]);
        el.textContent = msg;
        el.classList.remove('hidden');
        this._timers[id] = setTimeout(() => {
            delete this._timers[id];
            el.classList.add('hidden');
        }, 3000);
    },

    // Latest-wins guard: call before an await, and check the returned
    // function after it; it is false once a newer request with the same
    // key has started.
    startRequest(key) {
        const n = (this._seq[key] || 0) + 1;
        this._seq[key] = n;
        return () => this._seq[key] === n;
    },

    // Re-run every independent load after a write, in parallel.
    async refreshAll() {
        await Promise.all([
            this.loadSessions(),
            this.loadGlobalStats(),
            this.loadStats(),
            this.loadTeamStats()
        ]);
    },

    // The Finish button follows the open session: disabled once finished.
    applyFinishState() {
        const btn = document.getElementById('finish-session-btn');
        const finished = !this.currentSession || this.currentSession.duration !== 'Ongoing';
        btn.disabled = finished;
        btn.classList.toggle('disabled', finished);
    },

    closeSessionModal() {
        this._detailToken++;  // a load still in flight must not reopen it
        this.closeModal('session-modal');
    },

    closePlayerModal() {
        this.closeModal('player-modal');
    },

    isModalOpen(id) {
        return !document.getElementById(id).classList.contains('hidden');
    },

    // Modal focus handling: remember the opener, move focus into the dialog,
    // and give it back on close. Re-rendering an already open modal keeps focus.
    _openers: {},
    openModal(id) {
        const modal = document.getElementById(id);
        if (!modal.classList.contains('hidden')) return;
        const opener = document.activeElement;
        this._openers[id] = opener && opener !== document.body ? {
            el: opener,
            card: opener.dataset ? opener.dataset.sessionId : undefined
        } : null;
        modal.classList.remove('hidden');
        modal.focus();
    },

    closeModal(id) {
        const modal = document.getElementById(id);
        const wasOpen = !modal.classList.contains('hidden');
        modal.classList.add('hidden');
        const opener = this._openers[id];
        delete this._openers[id];
        if (!wasOpen || !opener) return;
        // The list may have been re-rendered while the modal was open.
        let el = opener.el;
        if (!el.isConnected && opener.card) {
            el = document.querySelector(`.session-card[data-session-id="${opener.card}"]`);
        }
        if (el && el.isConnected) el.focus();
    }
};
