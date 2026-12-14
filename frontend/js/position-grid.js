// A/D grid: pick teams and positions in one tap. One row per player; Team 1's
// [A][D] buttons on the left of the name, Team 2's on the right. Each team has
// one attacker and one defender slot. Used for the new-session form, the
// lineup editor and the match editor. State lives in this.pickers[containerId].
const POSITION_ICON = { attack: '⚔', defence: '🛡' };
const POSITION_LABEL = { attack: 'Attack', defence: 'Defence' };

Object.assign(app, {
    // names: the rows to offer (order kept). team1/team2: current members as
    // { name, position } (position may be null: a member with no known
    // position, e.g. an old match; kept as such unless a slot is tapped).
    renderPositionGrid(containerId, names, team1 = [], team2 = []) {
        const state = { names: [], slots: { 1: {}, 2: {} }, extra: { 1: [], 2: [] }, filter: '' };
        this.pickers = this.pickers || {};
        this.pickers[containerId] = state;
        [[1, team1], [2, team2]].forEach(([team, members]) => members.forEach(m => {
            const pos = m.position;
            if ((pos === 'attack' || pos === 'defence') && !state.slots[team][pos]) state.slots[team][pos] = m.name;
            else state.extra[team].push(m.name);
        }));
        this.setPositionGridNames(containerId, names);
    },

    // Replace the offered rows, keeping the picks (members always stay listed).
    setPositionGridNames(containerId, names) {
        const state = this.pickers[containerId];
        const seen = new Set();
        const rows = [];
        const add = n => { const k = n.trim().toLowerCase(); if (k && !seen.has(k)) { seen.add(k); rows.push(n.trim()); } };
        this.gridMembers(state).forEach(m => add(m.name));
        names.forEach(add);
        state.names = rows;
        this.drawPositionGrid(containerId);
    },

    // Every member as { name, team, position|null }.
    gridMembers(state) {
        const out = [];
        [1, 2].forEach(team => {
            ['attack', 'defence'].forEach(pos => { if (state.slots[team][pos]) out.push({ name: state.slots[team][pos], team, position: pos }); });
            state.extra[team].forEach(name => out.push({ name, team, position: null }));
        });
        return out;
    },

    // Take a name off both teams (its slot and the unknown-position list).
    removeFromGrid(state, name) {
        [1, 2].forEach(team => {
            ['attack', 'defence'].forEach(pos => { if (state.slots[team][pos] === name) state.slots[team][pos] = null; });
            state.extra[team] = state.extra[team].filter(n => n !== name);
        });
    },

    // Tap a slot: set it, clear it (tapping your own), or take it over (the
    // previous holder leaves the team). A name holds at most one slot, and a
    // team has at most two players.
    pressGridSlot(containerId, name, team, pos) {
        const state = this.pickers[containerId];
        const holder = state.slots[team][pos];
        if (holder === name) {
            state.slots[team][pos] = null;
        } else {
            this.removeFromGrid(state, name);
            if (holder) this.removeFromGrid(state, holder);
            state.slots[team][pos] = name;
            // At most two per team: members with no known position (old
            // matches) make room, oldest first.
            const size = () => ['attack', 'defence'].filter(p => state.slots[team][p]).length + state.extra[team].length;
            while (size() > 2 && state.extra[team].length) state.extra[team].shift();
        }
        this.drawPositionGrid(containerId);
        const again = [...document.querySelectorAll(`#${containerId} [data-grid-slot]`)]
            .find(b => b.dataset.name === name && b.dataset.team === String(team) && b.dataset.pos === pos);
        if (again) again.focus();
    },

    // { team1, team2 } as API team entries: { name, position } or { name }.
    readPositionGrid(containerId) {
        const members = this.gridMembers(this.pickers[containerId]);
        const side = team => members.filter(m => m.team === team)
            .map(m => (m.position ? { name: m.name, position: m.position } : { name: m.name }));
        return { team1: side(1), team2: side(2) };
    },

    positionGridValid(containerId) {
        const t = this.readPositionGrid(containerId);
        return t.team1.length > 0 && t.team2.length > 0;
    },

    // Enable the grid's save button(s) only while both teams have a player.
    refreshPickerButtons(containerId) {
        if (!this.pickers || !this.pickers[containerId]) return;
        const valid = this.positionGridValid(containerId);
        document.querySelectorAll(`[data-picker-save="${containerId}"]`).forEach(btn => { btn.disabled = !valid; });
    },

    // "Team 1: ⚔ Alice · 🛡 Bob" summary of one side.
    gridSideSummary(state, team) {
        const parts = [];
        ['attack', 'defence'].forEach(pos => {
            const n = state.slots[team][pos];
            if (n) parts.push(`<span title="${POSITION_LABEL[pos]}">${POSITION_ICON[pos]}</span> ${esc(n)}`);
        });
        state.extra[team].forEach(n => parts.push(esc(n)));
        return parts.join(' · ') || '<span class="pg-empty">needs at least one player</span>';
    },

    drawPositionGrid(containerId) {
        const el = document.getElementById(containerId);
        const state = this.pickers && this.pickers[containerId];
        if (!el || !state) return;
        const members = this.gridMembers(state);
        const slotButtons = (name, team) => ['attack', 'defence'].map(pos => {
            const on = state.slots[team][pos] === name;
            const member = !on && state.extra[team].includes(name);
            const label = `${POSITION_LABEL[pos]}, Team ${team}`;
            return `<button type="button" class="pg-btn${on ? ' on' : ''}${member ? ' member' : ''}" data-grid-slot="${containerId}"
                data-name="${esc(name)}" data-team="${team}" data-pos="${pos}" aria-pressed="${on}"
                aria-label="${esc(name)}: ${label}" title="${label}">${pos === 'attack' ? 'A' : 'D'}</button>`;
        }).join('');
        const filter = state.filter.trim().toLowerCase();
        const rows = state.names.map(name => {
            const picked = members.some(m => m.name === name);
            const hidden = filter && !picked && !name.toLowerCase().includes(filter);
            return `<div class="pg-row${picked ? ' picked' : ''}"${hidden ? ' hidden' : ''} data-grid-row="${esc(name.toLowerCase())}">
                    <span class="pg-slots t1">${slotButtons(name, 1)}</span>
                    <span class="pg-name">${esc(name)}</span>
                    <span class="pg-slots t2">${slotButtons(name, 2)}</span>
                </div>`;
        }).join('');
        el.innerHTML = `<div class="pg">
                <div class="pg-summary">
                    <div class="pg-side t1"><strong>Team 1</strong> ${this.gridSideSummary(state, 1)}</div>
                    <div class="pg-side t2"><strong>Team 2</strong> ${this.gridSideSummary(state, 2)}</div>
                </div>
                <div class="pg-head"><span class="t1">Team 1</span><span></span><span class="t2">Team 2</span></div>
                <div class="pg-rows">${rows || '<div class="pg-empty">No players yet: add one below.</div>'}</div>
                <div class="pg-add">
                    <input type="search" data-grid-search="${containerId}" value="${esc(state.filter)}"
                        placeholder="Search or add a player…" aria-label="Search or add a player" autocomplete="off">
                    <button type="button" data-grid-add="${containerId}">Add</button>
                </div>
            </div>`;
        this.refreshPickerButtons(containerId);
    },

    // Filter rows as you type, without redrawing (keeps the input's focus).
    filterPositionGrid(containerId, text) {
        const state = this.pickers[containerId];
        state.filter = text;
        const f = text.trim().toLowerCase();
        document.querySelectorAll(`#${containerId} [data-grid-row]`).forEach(row => {
            row.hidden = !!f && !row.classList.contains('picked') && !row.dataset.gridRow.includes(f);
        });
    },

    // Add the typed name as a row (if new) and clear the search.
    addPositionGridName(containerId) {
        const state = this.pickers[containerId];
        const name = state.filter.trim();
        if (!name) return;
        if (name.length > 50) {
            alert('Player name exceeds 50 characters');
            return;
        }
        const existing = state.names.find(n => n.toLowerCase() === name.toLowerCase());
        if (!existing) state.names.unshift(name);
        state.filter = '';
        this.drawPositionGrid(containerId);
        const input = document.querySelector(`[data-grid-search="${containerId}"]`);
        if (input) input.focus();
    },

    // One set of document listeners for every grid (they re-render).
    initPositionGrids() {
        document.addEventListener('click', e => {
            const slot = e.target.closest('[data-grid-slot]');
            if (slot) this.pressGridSlot(slot.dataset.gridSlot, slot.dataset.name, Number(slot.dataset.team), slot.dataset.pos);
            const add = e.target.closest('[data-grid-add]');
            if (add) this.addPositionGridName(add.dataset.gridAdd);
        });
        document.addEventListener('input', e => {
            const search = e.target.closest('[data-grid-search]');
            if (search) this.filterPositionGrid(search.dataset.gridSearch, search.value);
        });
        document.addEventListener('keydown', e => {
            const search = e.target.closest('[data-grid-search]');
            if (search && e.key === 'Enter') {
                // Inside a form Enter would submit it: here it adds the name.
                e.preventDefault();
                this.addPositionGridName(search.dataset.gridSearch);
            }
        });
    },

    // Attacker first, then defender, then members with no known position.
    byPosition(players) {
        const order = { attack: 0, defence: 1 };
        return players.slice().sort((a, b) => (order[a.position] ?? 2) - (order[b.position] ?? 2));
    },

    // "⚔ Alice, 🛡 Bob": names with the position played, attacker first.
    teamNames(players) {
        return this.byPosition(players).map(p => `${this.positionIcon(p.position)}${esc(p.name)}`).join(', ');
    },

    positionIcon(position) {
        return POSITION_ICON[position] ? `<span title="${POSITION_LABEL[position]}">${POSITION_ICON[position]}</span> ` : '';
    },
});
