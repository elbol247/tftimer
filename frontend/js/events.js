// Event page: event list, form, fixtures, scores, playoff, print.
Object.assign(app, {
    // ------------------------------------------------ admin: keys and review
    // ------------------------------------------------------------------
    // Events (one-evening tournaments with fixed teams)
    // ------------------------------------------------------------------
    // saves: debounced score saves not sent yet (key -> function), see evSchedule.
    // retry: the last failed write per row (key -> {label, fn}), see evRun.
    // busy / writes: writes queued or running / ever started, see evRefresh.
    ev: { view: null, id: null, drafts: {}, rows: {}, timers: {}, saves: {}, retry: {}, busy: 0, writes: 0, queue: Promise.resolve(), panel: null, pd: {}, armed: null, flash: {}, key: null, manual: null },
    evForm: null,
    EV_MAX_TEAMS: 12,
    EV_REFRESH_MS: 25000,

    evFresh(view) {
        return { view, id: view ? view.id : null, drafts: {}, rows: {}, timers: {}, saves: {}, retry: {}, busy: 0, writes: 0, queue: Promise.resolve(), panel: null, pd: {}, armed: null, flash: {}, key: null, manual: null };
    },

    // Replace the event state; scores typed into the old one are sent first.
    evReplace(view) {
        this.evFlush();
        this.ev = this.evFresh(view);
    },

    // Admin keys write everything; an event key only this event's fixtures.
    evIsAdmin() { return !!this.me && this.me.role === 'admin'; },
    evCanScore() {
        const v = this.ev.view;
        return !!v && !v.closed_at && !!this.me && (this.me.role === 'admin' || this.me.event_id === v.id);
    },
    evShowPane(name) {
        ['list', 'form', 'detail'].forEach(p => document.getElementById(`events-${p}-view`).classList.toggle('hidden', p !== name));
    },

    async loadEventsView() {
        this.clearMessage('events-error');
        this.evReplace(null);
        this.evShowPane('list');
        const box = document.getElementById('events-list');
        const current = this.startRequest('events');
        try {
            const list = await api('/events');
            if (!current()) return;
            const sorted = list.slice().sort((a, b) => (a.closed_at ? 1 : 0) - (b.closed_at ? 1 : 0));
            box.innerHTML = sorted.length ? sorted.map(e => `
                    <div class="ev-list-item">
                        <div>
                            <button type="button" class="link-btn" onclick="app.evOpen(${e.id})">${esc(e.name)}</button>
                            <div class="teams-muted">${esc((e.starts_at || '').slice(0, 10))} · ${e.teams} teams${e.closed_at ? ' · closed' : ''}</div>
                        </div>
                        <div style="min-width: 120px;"><strong>${e.played}/${e.total}</strong> played
                            <div class="ev-bar"><i style="width: ${e.total ? Math.round(e.played / e.total * 100) : 0}%"></i></div></div>
                    </div>`).join('') : '<p class="teams-muted">No events yet.</p>';
        } catch (err) {
            if (!current()) return;
            box.innerHTML = '';
            this.showError('events-error', 'Failed to load events: ' + err.message);
        }
    },

    async evOpen(id) {
        this.clearMessage('events-error');
        const current = this.startRequest('events');
        let view;
        try {
            view = await api(`/events/${id}`);
        } catch (err) {
            if (current()) this.showError('events-error', 'Failed to load the event: ' + err.message);
            return;
        }
        if (!current()) return;
        this.evReplace(view);
        this.evShowPane('detail');
        this.evRender();
    },

    // ---- new / edit form
    // rows: prefilled pairs (or null); editId: the event whose teams are edited.
    async evOpenForm(rows, editId) {
        this.clearMessage('events-form-error');
        const view = editId ? this.ev.view : null;
        const start = rows || (view ? view.teams.filter(t => t.status === 'active').map(t => t.members.map(m => m.name)) : null)
            || Array.from({ length: 6 }, () => ['', '']);
        this.evForm = { editId: editId || null, name: view ? view.name : '', rows: start.map(r => [r[0] || '', r[1] || '']) };
        document.getElementById('events-form-title').textContent = view ? `Edit teams: ${view.name}` : 'New event';
        document.getElementById('events-form-save').textContent = view ? 'Save teams' : 'Create event';
        document.getElementById('events-form-name-row').classList.toggle('hidden', !!view);
        document.getElementById('events-form-name').value = this.evForm.name;
        this.evShowPane('form');
        this.evRenderFormRows();
        try {
            const players = await api('/players');
            document.getElementById('events-players').innerHTML = players.map(p => `<option value="${esc(p.name)}"></option>`).join('');
        } catch (_) { /* suggestions are optional */ }
    },

    // The Teams view's balancer card hands its pairs over.
    evUseTeams(i) {
        const opt = this.teams.result.options[i];
        const rows = opt.teams.filter(x => !x.team7).map(x => x.members.map(m => m.name));
        this.show('events');
        this.evOpenForm(rows);
    },

    evRenderFormRows() {
        const f = this.evForm;
        document.getElementById('events-form-rows').innerHTML = f.rows.map((r, i) => `
                <div class="ev-form-row">
                    <strong style="width: 2.2em;">${i + 1}</strong>
                    <input type="text" list="events-players" maxlength="50" value="${esc(r[0])}" placeholder="Player 1" aria-label="Team ${i + 1}, player 1" oninput="app.evForm.rows[${i}][0] = this.value">
                    <input type="text" list="events-players" maxlength="50" value="${esc(r[1])}" placeholder="Player 2" aria-label="Team ${i + 1}, player 2" oninput="app.evForm.rows[${i}][1] = this.value">
                    <button type="button" class="secondary" onclick="app.evFormRemoveRow(${i})" ${f.rows.length <= 2 ? 'disabled' : ''} aria-label="Remove team ${i + 1}">Remove</button>
                </div>`).join('');
    },
    evFormAddRow() {
        this.clearMessage('events-form-error');
        if (this.evForm.rows.length >= this.EV_MAX_TEAMS) { this.showError('events-form-error', `At most ${this.EV_MAX_TEAMS} teams.`); return; }
        this.evForm.rows.push(['', '']);
        this.evRenderFormRows();
    },
    evFormRemoveRow(i) {
        if (this.evForm.rows.length <= 2) return;
        this.evForm.rows.splice(i, 1);
        this.evRenderFormRows();
    },
    evCancelForm() {
        if (this.evForm && this.evForm.editId) { this.evShowPane('detail'); this.evRender(); } else this.loadEventsView();
    },

    async evSubmitForm(e) {
        e.preventDefault();
        this.clearMessage('events-form-error');
        const f = this.evForm;
        const teams = f.rows.map(r => [r[0].trim(), r[1].trim()]);
        const name = f.name.trim();
        if (!f.editId && !name) { this.showError('events-form-error', 'Give the event a name.'); return; }
        if (teams.some(t => !t[0] || !t[1])) { this.showError('events-form-error', 'Every team needs two player names.'); return; }
        const btn = document.getElementById('events-form-save');
        btn.disabled = true;
        try {
            const view = f.editId
                ? await api(`/events/${f.editId}/teams`, jsonOpts('PUT', { teams }))
                : await api('/events', jsonOpts('POST', { name, teams }));
            this.startRequest('events');  // a list or event load still in flight must not replace this
            this.evReplace(view);
            this.evShowPane('detail');
            this.evRender();
        } catch (err) {
            this.showError('events-form-error', err.message);
        } finally {
            btn.disabled = false;
        }
    },

    // ---- the event page
    evTeam(v, id) { return v.teams.find(x => x.id === id); },
    evTeamNames(v, id) {
        const t = this.evTeam(v, id);
        return t ? t.members.map(m => m.name) : [];
    },
    evTeamNumber(v, id) {
        const t = this.evTeam(v, id);
        return t ? t.number : '?';
    },
    // Average Elo of a team, or of the given players when they are its current members (null if one is not).
    evAvg(v, id, names) {
        const t = this.evTeam(v, id);
        if (!t) return null;
        const ms = names ? names.map(n => t.members.find(m => m.name === n)) : t.members;
        return ms.length && ms.every(Boolean) ? ms.reduce((s, m) => s + m.rating, 0) / ms.length : null;
    },
    evHhmm(ts) { return (ts || '').slice(11, 16); },
    evRrFixtures(v) { return v.fixtures.filter(f => f.stage === 'rr').sort((a, b) => a.seq - b.seq); },

    evRender() {
        const v = this.ev.view;
        if (!v) return;
        const box = document.getElementById('events-detail');
        // Keep keyboard focus and caret in a score box across the redraw.
        const act = document.activeElement;
        const focus = act && box.contains(act) && act.id ? { id: act.id, s: act.selectionStart, e: act.selectionEnd } : null;
        const canScore = this.evCanScore();
        const fx = this.evRrFixtures(v);
        const live = fx.filter(f => f.status !== 'dropped');
        const done = live.filter(f => f.result);
        const open = live.filter(f => !f.result);
        const now = open[0], next = open[1];
        const started = v.fixtures.some(f => f.session_id || f.result);
        const nowTeams = now ? [now.team_a, now.team_b] : [];
        const ev = this.ev;
        const admin = this.evIsAdmin(), closed = !!v.closed_at;
        const rrOpen = canScore && !v.playoff;
        const po = v.fixtures.filter(f => f.stage !== 'rr' && f.status !== 'dropped').sort((a, b) => a.seq - b.seq);
        const rrDone = live.length > 0 && open.length === 0;

        const retryBtn = key => ev.retry[key] ? `<button type="button" class="secondary no-print" onclick="app.evRetry('${key}')">Retry</button>` : '';
        const armBtn = (key, label, armed, onclick) => `<button type="button" class="${ev.armed === key ? 'danger' : 'secondary'}" onclick="${onclick}">${ev.armed === key ? armed : label}</button>`;
        const teamsHtml = v.teams.map(t => {
            const trow = ev.rows['t' + t.id];
            const acts = admin && !closed && t.status === 'active'
                ? `<div class="ev-tm-act no-print">${v.playoff ? '' : armBtn('later' + t.id, 'Later', 'Really later?', `app.evTeamLater(${t.id})`) + armBtn('leave' + t.id, 'Leave', 'Really leave?', `app.evTeamLeave(${t.id})`)}</div>` : '';
            const msg = trow ? `<div class="${trow.kind === 'bad' ? 'ev-bad' : 'teams-muted'}">${esc(trow.text)}</div>` : '';
            return `
                <div class="ev-team${nowTeams.includes(t.id) ? ' on' : ''}">
                    <b>Team ${t.number}</b><span class="teams-muted">${Math.round(t.members.reduce((s, m) => s + m.rating, 0))} Elo${t.late ? ' · late' : ''}${t.status === 'left' ? ' · left' : ''}</span>
                    ${t.members.map(m => `<div class="ev-pl"><span>${esc(m.name)}</span><span class="teams-muted">${Math.round(m.rating)}</span></div>`).join('')}
                    ${acts}${msg}
                </div>`;
        }).join('');

        // Once played, a team shows the players it was played with.
        const name = (f, side) => {
            const sd = this.evSide(v, f, side);
            if (sd.wait) return `<span class="ev-wl">${esc(sd.wait)}</span>`;
            const id = sd.id, names = sd.names;
            return `<span class="ev-tl">Team ${this.evTeamNumber(v, id)}</span><small>${names.map((n, i) => `<span class="ev-nm">${i ? '+\u00a0' : ''}${esc(n)}</span>`).join('')}</small>`;
        };
        const fixtureHtml = f => {
            const dropped = f.status === 'dropped';
            const d = this.ev.drafts[f.id] || {};
            const val = side => d[side] !== undefined ? d[side] : (f.result ? f.result[side === 'a' ? 0 : 1] : '');
            const cls = side => {
                if (!f.result) return '';
                const mine = f.result[side === 'a' ? 0 : 1], other = f.result[side === 'a' ? 1 : 0];
                return mine > other ? ' won' : mine < other ? ' lost' : '';
            };
            const sq = side => `<input class="ev-sq" id="ev-${side}-${f.id}" type="number" inputmode="numeric" min="0" max="99" value="${esc(val(side))}" aria-label="Match ${f.seq}, team ${this.evTeamNumber(v, side === 'a' ? f.team_a : f.team_b)} score" ${rrOpen && !dropped ? '' : 'disabled'} oninput="app.evEdit(${f.id})">`;
            const row = this.ev.rows[f.id];
            const arm = row && row.kind === 'arm';
            let meta = '';
            if (dropped) {
                meta = '<span>Dropped</span>';
            } else {
                if (f === now) meta += '<span class="ev-tag">Playing now</span>';
                else if (f === next) meta += '<span class="ev-tag">Next</span>';
                else {
                    const a = this.evSide(v, f, 'a').avg, b = this.evSide(v, f, 'b').avg;
                    if (a != null && b != null) {
                        const p = 1 / (1 + 10 ** ((b - a) / 400)), pct = Math.round(Math.max(p, 1 - p) * 100);
                        meta += pct === 50 ? '<span class="no-print">even match</span>' : `<span class="no-print"><strong>Team ${this.evTeamNumber(v, p >= 0.5 ? f.team_a : f.team_b)}</strong> ${pct}%</span>`;
                    }
                }
                if (row && row.kind === 'wait') meta += `<span>${esc(row.text)}</span>`;
                else {
                    if (row && row.kind === 'bad') meta += `<span class="ev-bad">${esc(row.text)}</span>${retryBtn(f.id)}`;
                    if (f.result) {
                        meta += '<span class="ev-ok no-print">Saved ✓</span>';
                        if (rrOpen) meta += `<button type="button" class="${arm ? 'danger' : 'secondary'}" onclick="app.evDelete(${f.id})">${arm ? 'Really delete?' : 'Delete'}</button>`;
                    } else if (f.session_id) {
                        meta += `<span class="no-print">Started ${esc(this.evHhmm(f.started_at))}</span>`;
                        if (rrOpen) meta += `<button type="button" class="${arm ? 'danger' : 'secondary'}" onclick="app.evDelete(${f.id})">${arm ? 'Really undo?' : 'Undo start'}</button>`;
                    }
                    else if (rrOpen) meta += `<button type="button" class="secondary" onclick="app.evStart(${f.id})">Start</button>`;
                }
            }
            return `<div class="ev-fx${f === now ? ' now' : ''}${dropped ? ' dropped' : ''}">
                    <div class="ev-t r${cls('a')}">${name(f, 'a')}</div>
                    <div style="white-space: nowrap;">${sq('a')} : ${sq('b')}</div>
                    <div class="ev-t${cls('b')}">${name(f, 'b')}</div>
                    <div class="ev-meta"><span class="ev-n">${f.seq}</span>${meta}</div>
                </div>`;
        };

        // A play-off tie: one score pair per game, opened one at a time.
        const STAGES = this.EV_STAGES;
        const tieHtml = f => {
            const known = f.team_a != null && f.team_b != null;
            const decided = !!f.result;
            const wa = f.games.filter(g => g.a > g.b).length, wb = f.games.filter(g => g.b > g.a).length;
            const row = ev.rows[f.id];
            const arm = row && row.kind === 'arm';
            const cls = id => decided && f.winner != null ? (f.winner === id ? ' won' : ' lost') : '';
            const box = (k, side) => {
                const g = f.games[k - 1];
                const d = ev.drafts[`${f.id}g${k}`] || {};
                const val = d[side] !== undefined ? d[side] : (g ? g[side] : '');
                const on = canScore && known && k <= f.games.length + 1 && (!decided || k <= f.games.length);
                return `<input class="ev-sq" id="ev-${side}-${f.id}-g${k}" type="number" inputmode="numeric" min="0" max="99" value="${esc(val)}" aria-label="${STAGES[f.stage]}, game ${k}, ${side === 'a' ? 'first' : 'second'} side score" ${on ? '' : 'disabled'} oninput="app.evEditGame(${f.id}, ${k})">`;
            };
            const games = Array.from({ length: f.best_of }, (_, i) => `<span class="ev-g"><span>G${i + 1}</span>${box(i + 1, 'a')}:${box(i + 1, 'b')}</span>`).join('');
            let meta = `<span class="ev-n">${f.seq}</span><span class="ev-stage">${STAGES[f.stage]}</span><span>best of ${f.best_of}</span>`;
            if (f.games.length) meta += `<span><strong>games ${wa}:${wb}</strong></span>`;
            if (!known) meta += '<span class="no-print">Waiting for the semi-finals</span>';
            if (row && row.kind === 'wait') meta += `<span>${esc(row.text)}</span>`;
            else {
                if (row && row.kind === 'bad') meta += `<span class="ev-bad">${esc(row.text)}</span>${retryBtn(f.id)}`;
                if (decided) meta += '<span class="ev-ok no-print">Decided ✓</span>';
                if (f.session_id && canScore) meta += `<button type="button" class="${arm ? 'danger' : 'secondary'}" onclick="app.evDelete(${f.id})">${arm ? 'Really delete?' : 'Delete'}</button>`;
                else if (!f.session_id && known && canScore) meta += `<button type="button" class="secondary" onclick="app.evStart(${f.id})">Start</button>`;
            }
            return `<div class="ev-fx">
                    <div class="ev-t r${cls(f.team_a)}">${name(f, 'a')}</div>
                    <div>vs</div>
                    <div class="ev-t${cls(f.team_b)}">${name(f, 'b')}</div>
                    <div class="ev-games">${games}</div>
                    <div class="ev-meta">${meta}</div>
                </div>`;
        };

        // Results grid, read from the row team's side.
        const res = {};
        done.forEach(f => { res[`${f.team_a}-${f.team_b}`] = f.result; res[`${f.team_b}-${f.team_a}`] = [f.result[1], f.result[0]]; });
        const grid = `<tr><th></th>${v.teams.map(t => `<th>${t.number}</th>`).join('')}</tr>` +
            v.teams.map(r => `<tr><th class="h">Team ${r.number}<br><small>${esc(r.members.map(m => m.name).join(' + '))}</small></th>${v.teams.map(c => {
                if (r.id === c.id) return '<td class="x"></td>';
                const x = res[`${r.id}-${c.id}`];
                return x ? `<td class="${x[0] > x[1] ? 'w' : x[0] < x[1] ? 'l' : ''}">${x[0]}:${x[1]}</td>` : '<td></td>';
            }).join('')}</tr>`).join('');

        const draws = v.standings.some(s => s.drawn);
        const stand = `<tr><th>Place</th><th>Team</th><th>Played</th><th>Won</th>${draws ? '<th>Drawn</th>' : ''}<th>Lost</th><th>Goals</th><th>+/−</th></tr>` +
            v.standings.map((s, k) => {
                const gd = s.goals_for - s.goals_against;
                return `<tr class="${k === 0 && s.played ? 'lead' : ''}"><td class="pl1">${done.length ? k + 1 : ''}</td><td class="tm">Team ${this.evTeamNumber(v, s.team)}<small>${this.evTeamNames(v, s.team).map((n, i) => `<span class="ev-nm">${i ? '+\u00a0' : ''}${esc(n)}</span>`).join('')}</small></td><td>${s.played}</td><td>${s.won}</td>${draws ? `<td>${s.drawn}</td>` : ''}<td>${s.lost}</td><td>${s.goals_for}:${s.goals_against}</td><td>${gd > 0 ? '+' + gd : gd}</td></tr>`;
            }).join('');

        const poLeft = po.filter(f => !f.result).length;
        const progress = open.length ? `${done.length} of ${live.length} played · ~${v.minutes_left} min left`
            : `All ${live.length} played${po.length ? (poLeft ? ` · play-off: ${po.length - poLeft} of ${po.length} ties decided · ~${v.minutes_left} min left` : ' · play-off finished') : ''}`;
        const winnerHtml = v.winner != null ? `<div class="ev-win">Winner: Team ${this.evTeamNumber(v, v.winner)} (${esc(this.evTeamNames(v, v.winner).join(' + '))})</div>` : '';
        const banner = (closed ? `<div class="ev-banner">Closed ${esc(this.evHhmm(v.closed_at))}</div>` : '')
            + (v.reopened_by ? `<div class="teams-muted">Reopened by ${esc(v.reopened_by)} at ${esc(this.evHhmm(v.reopened_at))}</div>` : '');

        // Action bar (admin); print and copy for everyone.
        const flash = (k, label) => ev.flash[k] || label;
        const actRow = ev.rows.act;
        const actMsg = actRow ? `<div class="${actRow.kind === 'bad' ? 'ev-bad' : 'teams-muted'}" role="status">${esc(actRow.text)}</div>` : '';
        const activeTeams = v.teams.filter(t => t.status === 'active');
        const noTieStarted = !po.some(f => f.session_id);
        const pBtn = (name, label) => `<button type="button" class="${ev.panel === name ? 'primary' : 'secondary'}" onclick="app.evPanel('${name}')">${label}</button>`;
        let buttons = '';
        if (admin && !closed) {
            buttons += pBtn('swap', 'Swap player');
            if (!v.playoff) buttons += pBtn('add', 'Add team');
            if (rrDone && !v.playoff) buttons += pBtn('playoff', 'Start play-off');
            if (v.playoff && noTieStarted) buttons += armBtn('cancelpo', 'Cancel play-off', 'Really cancel?', 'app.evCancelPlayoff()');
            buttons += pBtn('key', 'Event key');
            buttons += armBtn('close', 'Close event', 'Really close?', 'app.evClose()');
        }
        if (admin && closed) buttons += '<button type="button" class="primary" onclick="app.evReopen()">Reopen</button>';
        buttons += '<button type="button" class="secondary" onclick="app.evPrint()">Print</button>';
        buttons += `<button type="button" class="secondary" onclick="app.evCopyResults()">${esc(flash('results', 'Copy results as text'))}</button>`;

        const pd = ev.pd;
        const names = `<datalist id="events-players-d">${(this.evPlayerNames || []).map(n => `<option value="${esc(n)}"></option>`).join('')}</datalist>`;
        const pair = (idA, idB) => `<div class="ev-form-row">
                        <input type="text" id="${idA}" list="events-players-d" maxlength="50" value="${esc(pd.a || '')}" placeholder="Player 1" aria-label="Player 1" oninput="app.ev.pd.a = this.value">
                        <input type="text" id="${idB}" list="events-players-d" maxlength="50" value="${esc(pd.b || '')}" placeholder="Player 2" aria-label="Player 2" oninput="app.ev.pd.b = this.value">
                    </div>`;
        const sel = (id, opts, cur, onchange, label) => `<label>${label}<select id="${id}" onchange="${onchange}">${opts.map(([val, text, dis]) => `<option value="${val}"${String(val) === String(cur) ? ' selected' : ''}${dis ? ' disabled' : ''}>${esc(text)}</option>`).join('')}</select></label>`;
        let panel = '';
        if (admin && !closed && ev.panel === 'swap') {
            panel = `<div class="ev-panel"><strong>Swap player</strong> <span class="teams-muted">Matches already started keep their players.</span>
                    <div class="ev-form-row" style="margin-top: 8px;">${sel('ev-p-team', activeTeams.map(t => [t.id, `Team ${t.number}: ${t.members.map(m => m.name).join(' + ')}`]), pd.team, 'app.evSwapPick(this.value)', 'Team')}</div>
                    ${pair('ev-p-a', 'ev-p-b')}${names}
                    <button type="button" class="primary" onclick="app.evSwapSave()">Save players</button></div>`;
        } else if (admin && !closed && ev.panel === 'add') {
            panel = `<div class="ev-panel"><strong>Add team</strong> <span class="teams-muted">Its matches are added at the end.</span>
                    <div style="margin-top: 8px;">${pair('ev-p-a', 'ev-p-b')}</div>${names}
                    <button type="button" class="primary" onclick="app.evAddTeamSave()">Add team</button></div>`;
        } else if (admin && !closed && ev.panel === 'playoff') {
            const g = k => [k, k === 1 ? '1 game' : `${k} games`];
            panel = `<div class="ev-panel"><strong>Start play-off</strong>
                    <div style="margin-top: 8px;">
                    ${sel('ev-p-size', [[2, 'Top 2 (final only)'], [4, 'Top 4', activeTeams.length < 4]], pd.size, "app.evPoSet('size', this.value)", 'Teams')}
                    ${sel('ev-p-best', [g(1), g(3), g(5)], pd.best, "app.evPoSet('best', this.value)", 'Games per tie')}
                    ${sel('ev-p-fin', [g(1), g(3), g(5)], pd.fin == null ? pd.best : pd.fin, "app.evPoSet('fin', this.value)", 'Final')}
                    ${Number(pd.size) === 4 ? `<label><input type="checkbox" id="ev-p-third" ${pd.third ? 'checked' : ''} onchange="app.ev.pd.third = this.checked">3rd-place match</label>` : ''}
                    </div>
                    <button type="button" class="primary" onclick="app.evPlayoffSave()">Start play-off</button></div>`;
        } else if (admin && !closed && ev.panel === 'key') {
            panel = `<div class="ev-panel"><strong>Event key</strong>
                    <div class="teams-muted">For a shared scoring device: it can only start, score and delete this event's matches, and stops working when the event is closed.</div>
                    ${ev.key ? `<div class="ev-key" id="ev-key-text">${esc(ev.key.key)}</div>
                        <div class="ev-bad">Shown only once. Copy it now.</div>
                        <button type="button" class="primary" onclick="app.evCopyKey()">${esc(flash('key', 'Copy key'))}</button>
                        <button type="button" class="secondary" onclick="app.evKeyDone()">Done</button>`
                    : '<button type="button" class="primary" style="margin-top: 6px;" onclick="app.evKeyCreate()">Create key</button>'}</div>`;
        }
        const manual = ev.manual ? `<div class="ev-panel"><div class="teams-muted">Copying did not work here. Select the text below and copy it yourself.</div><textarea id="ev-manual" rows="8" readonly>${esc(ev.manual)}</textarea></div>` : '';

        // Play-off section.
        let poHtml = '';
        if (po.length) {
            const p = v.playoff;
            const sum = p ? `Top ${p.size} · best of ${p.best_of} · final best of ${p.final_best_of}${p.third_place ? ' · 3rd-place match' : ''}` : '';
            poHtml = `<div class="card">
                    <h3>Play-off</h3>
                    <div class="teams-muted" style="margin-bottom: 6px;">${esc(sum)}.<span class="no-print"> Enter the games in order; the next game opens once the one before is saved, and no more once the tie is decided.</span></div>
                    ${winnerHtml}
                    ${po.map(tieHtml).join('')}
                </div>`;
        }

        box.innerHTML = `
                <div class="card">
                    <h2 style="margin-bottom: 4px;">${esc(v.name)}${closed ? ' <span class="teams-muted">(closed)</span>' : ''}</h2>
                    <div class="teams-muted">${esc((v.starts_at || '').slice(0, 10))} · ${progress}</div>
                    ${banner}${po.length ? '' : winnerHtml}
                    ${!canScore && !closed ? '<div class="teams-muted no-print">Read-only: sign in with an admin key or this event\'s key to enter scores.</div>' : ''}
                    <div class="ev-teams">${teamsHtml}</div>
                    ${admin && !closed && !started ? `<button type="button" class="secondary no-print" onclick="app.evOpenForm(null, ${v.id})">Edit teams</button>` : ''}
                    <div class="ev-actions no-print">${buttons}</div><div class="no-print">${actMsg}${panel}${manual}</div>
                </div>
                <div class="card">
                    <h3>Match order</h3>
                    <div class="teams-muted no-print" style="margin-bottom: 6px;">Press Start when a match begins (optional), then type both scores; each is saved a moment after you stop typing. To fix a score, type the new one.</div>
                    ${fx.map(fixtureHtml).join('')}
                </div>
                ${poHtml}
                <div class="card ev-pagebreak">
                    <h3>Results grid</h3>
                    <div class="table-scroll"><table class="ev-cross">${grid}</table></div>
                    <div class="teams-muted">Scores are shown from the row team's side.</div>
                </div>
                <div class="card">
                    <h3>Standings</h3>
                    <div class="table-scroll"><table class="ev-stand">${stand}</table></div>
                    <div class="teams-muted">Most wins, then goal difference, then the match between tied teams, then goals scored.</div>
                </div>`;
        if (focus) {
            const el = document.getElementById(focus.id);
            if (el) { el.focus(); try { el.setSelectionRange(focus.s, focus.e); } catch (_) { /* number inputs have no selection */ } }
        }
        if (ev.manual) { const ta = document.getElementById('ev-manual'); if (ta) { ta.focus(); ta.select(); } }
    },

    // ---- actions (admin)
    // Two clicks: the first arms the button for 4 s, the second runs it.
    evConfirm(name, run) {
        const ev = this.ev;
        clearTimeout(ev.timers.armed);
        if (ev.armed === name) { ev.armed = null; run(); return; }
        ev.armed = name;
        ev.timers.armed = setTimeout(() => {
            if (ev.armed === name) { ev.armed = null; if (this.ev === ev) this.evRender(); }
        }, 4000);
        this.evRender();
    },

    // One write on the event itself; closes the open panel when it succeeds.
    evAct(label, method, path, body) {
        const ev = this.ev;
        this.evRun('act', label, async () => {
            const opts = body === undefined ? { method } : jsonOpts(method, body);
            const view = await api(`/events/${ev.id}${path}`, opts);
            ev.panel = null;
            ev.pd = {};
            return view;
        });
    },
    evActError(text) { this.ev.rows.act = { kind: 'bad', text }; this.evRender(); },

    async evPanel(name) {
        const ev = this.ev, v = ev.view;
        ev.panel = ev.panel === name ? null : name;
        ev.key = null;
        ev.manual = null;
        delete ev.rows.act;
        ev.pd = {};
        if (ev.panel === 'swap') {
            const t = v.teams.find(x => x.status === 'active');
            if (t) ev.pd = { team: t.id, a: t.members[0] ? t.members[0].name : '', b: t.members[1] ? t.members[1].name : '' };
        } else if (ev.panel === 'playoff') {
            ev.pd = { size: v.teams.filter(t => t.status === 'active').length >= 4 ? 4 : 2, best: 3, fin: null, third: true };
        }
        this.evRender();
        if ((ev.panel === 'swap' || ev.panel === 'add') && !this.evPlayerNames) {
            try {
                this.evPlayerNames = (await api('/players')).map(p => p.name);
                if (this.ev === ev) this.evRender();
            } catch (_) { /* suggestions are optional */ }
        }
    },

    evSwapPick(tid) {
        const t = this.ev.view.teams.find(x => x.id === Number(tid));
        if (!t) return;
        this.ev.pd = { team: t.id, a: t.members[0] ? t.members[0].name : '', b: t.members[1] ? t.members[1].name : '' };
        this.evRender();
    },
    evSwapSave() {
        const pd = this.ev.pd, a = (pd.a || '').trim(), b = (pd.b || '').trim();
        if (!a || !b) return this.evActError('Both players need a name.');
        this.evAct('Saving…', 'PUT', `/teams/${pd.team}/members`, { players: [a, b] });
    },
    evAddTeamSave() {
        const pd = this.ev.pd, a = (pd.a || '').trim(), b = (pd.b || '').trim();
        if (!a || !b) return this.evActError('Both players need a name.');
        this.evAct('Adding…', 'POST', '/teams', { players: [a, b] });
    },
    evPoSet(field, value) {
        const pd = this.ev.pd;
        pd[field] = Number(value);
        this.evRender();
    },
    evPlayoffSave() {
        const pd = this.ev.pd;
        this.evAct('Starting the play-off…', 'POST', '/playoff', {
            size: pd.size, best_of: pd.best, final_best_of: pd.fin == null ? pd.best : pd.fin, third_place: pd.size === 4 && !!pd.third,
        });
    },
    evCancelPlayoff() { this.evConfirm('cancelpo', () => this.evAct('Cancelling…', 'DELETE', '/playoff')); },
    evClose() { this.evConfirm('close', () => this.evAct('Closing…', 'POST', '/close')); },
    evReopen() { this.evAct('Reopening…', 'POST', '/reopen'); },
    evTeamLater(tid) {
        this.evConfirm('later' + tid, () => this.evRun('t' + tid, 'Moving…', () => api(`/events/${this.ev.id}/teams/${tid}/later`, { method: 'POST' })));
    },
    evTeamLeave(tid) {
        this.evConfirm('leave' + tid, () => this.evRun('t' + tid, 'Leaving…', () => api(`/events/${this.ev.id}/teams/${tid}/leave`, { method: 'POST' })));
    },

    // The key is shown once, kept only in memory and never logged.
    evKeyCreate() {
        const ev = this.ev;
        this.evRun('act', 'Creating the key…', async () => {
            const res = await api(`/events/${ev.id}/key`, { method: 'POST' });
            ev.key = { key: res.key, name: res.name };
            return ev.view;
        });
    },
    evKeyDone() { this.ev.key = null; this.ev.panel = null; this.evRender(); },
    evCopyKey() { if (this.ev.key) this.evCopy('key', this.ev.key.key); },

    // ---- print and copy
    evPrint() { window.print(); },

    EV_STAGES: { semi: 'Semi-final', third: '3rd place', final: 'Final' },
    // One side of a fixture: the team and the players it was played with, or "Winner/Loser of match N" while unknown.
    evSide(v, f, which) {
        const id = which === 'a' ? f.team_a : f.team_b;
        if (id == null) {
            const semis = v.fixtures.filter(x => x.stage === 'semi' && x.status !== 'dropped').sort((a, b) => a.seq - b.seq);
            const s = semis[which === 'a' ? 0 : 1];
            return { wait: `${f.stage === 'third' ? 'Loser' : 'Winner'} of match ${s ? s.seq : '?'}` };
        }
        const played = which === 'a' ? f.players_a : f.players_b;
        // A started fixture keeps the players recorded at Start, even after a swap.
        const kept = f.session_id && played.length;
        return { id, names: kept ? played : this.evTeamNames(v, id), avg: this.evAvg(v, id, kept ? played : null) };
    },
    evName(v, id) { return this.evTeamNames(v, id).join(' + '); },
    evResultsText(v) {
        const STAGES = this.EV_STAGES;
        const side = (f, which) => { const sd = this.evSide(v, f, which); return sd.wait || sd.names.join(' + '); };
        const lines = [v.name, '', 'Results:'];
        let inPlayoff = false;
        v.fixtures.filter(f => f.status !== 'dropped').sort((a, b) => a.seq - b.seq).forEach(f => {
            if (f.stage !== 'rr' && !inPlayoff) { inPlayoff = true; lines.push('', 'Play-off:'); }
            const gl = f.stage === 'rr' ? '' : f.games.map(g => `${g.a}:${g.b}`).join(', ');
            lines.push(`${f.seq}. ${f.stage === 'rr' ? '' : STAGES[f.stage] + ': '}${side(f, 'a')} ${f.result ? f.result[0] + ':' + f.result[1] : '–:–'} ${side(f, 'b')}${gl ? ` (${gl})` : ''}`);
        });
        lines.push('', 'Round-robin standings:');
        v.standings.forEach((s, k) => {
            const gd = s.goals_for - s.goals_against;
            lines.push(`${k + 1}. ${this.evName(v, s.team)}: ${s.won} won, ${s.lost} lost${s.drawn ? `, ${s.drawn} drawn` : ''}, goals ${s.goals_for}:${s.goals_against} (${gd > 0 ? '+' + gd : gd})`);
        });
        if (v.winner != null) lines.push('', `Winner: ${this.evName(v, v.winner)}`);
        return lines.join('\n');
    },
    evCopyResults() { this.evCopy('results', this.evResultsText(this.ev.view)); },

    // If copying fails the results text is shown selected.
    async evCopy(name, text) {
        const ev = this.ev;
        const ok = await copyText(text);
        if (this.ev !== ev) return;
        if (ok) ev.flash[name] = 'Copied';
        else { ev.flash[name] = 'Copy did not work'; if (name === 'results') ev.manual = text; }
        this.evRender();
        setTimeout(() => { delete ev.flash[name]; if (this.ev === ev) this.evRender(); }, 2500);
    },

    // Writes run one after another so a slow reply never overwrites a newer one.
    // A failed write is kept in ev.retry for the row's Retry button; api()
    // times out a hung request, and the final catch keeps the queue alive even
    // if a redraw throws.
    evRun(fid, label, fn, ev = this.ev) {
        ev.rows[fid] = { kind: 'wait', text: label };
        delete ev.retry[fid];
        ev.busy++;
        ev.writes++;
        if (this.ev === ev) this.evRender();
        ev.queue = ev.queue.then(async () => {
            try {
                const view = await fn();
                if (this.ev !== ev) return;
                ev.view = view;
                delete ev.rows[fid];
            } catch (err) {
                if (this.ev !== ev) return;
                ev.rows[fid] = { kind: 'bad', text: err.message };
                ev.retry[fid] = { label, fn };
            } finally {
                ev.busy--;
            }
            this.evRender();
        }).catch(err => {
            console.error('Failed to update the event page:', err);
            if (this.ev === ev) this.showError('events-error', `Failed to update the event page: ${err.message}. Open the event again to see the current state.`);
        });
    },

    evRetry(fid) {
        const r = this.ev.retry[fid];
        if (r) this.evRun(fid, r.label, r.fn);
    },

    // Debounced score saves: each runs ~900 ms after the last keystroke, or at
    // once from evFlush (page hidden or closed, leaving the event).
    evSchedule(ev, key, save) {
        clearTimeout(ev.timers[key]);
        ev.saves[key] = save;
        ev.timers[key] = setTimeout(() => this.evFlushKey(ev, key), 900);
    },
    evUnschedule(ev, key) {
        clearTimeout(ev.timers[key]);
        delete ev.timers[key];
        delete ev.saves[key];
    },
    evFlushKey(ev, key) {
        const save = ev.saves[key];
        this.evUnschedule(ev, key);
        if (save) save();
    },
    evFlush() {
        const ev = this.ev;
        if (ev && ev.saves) Object.keys(ev.saves).forEach(k => this.evFlushKey(ev, k));
    },

    // Pick up what other devices entered: every EV_REFRESH_MS while an event
    // is on screen, and when the page becomes visible again. Skipped (and a
    // late answer dropped) while anything here is being typed, waiting to be
    // saved or saving, so it never overwrites local input.
    evBusyHere(ev) {
        const act = document.activeElement;
        let typing = !!act && document.getElementById('events-detail').contains(act) && act.matches('input, select, textarea');
        if (typing && act.classList.contains('ev-sq')) {
            // A score box only counts while it holds an unsaved draft.
            const m = /^ev-[ab]-(\d+)(?:-g(\d+))?$/.exec(act.id);
            typing = !m || (m[2] ? `${m[1]}g${m[2]}` : m[1]) in ev.drafts;
        }
        return typing || ev.busy > 0 || Object.keys(ev.saves).length > 0 || !!ev.panel || !!ev.manual;
    },
    async evRefresh() {
        const ev = this.ev;
        if (!ev.view || document.hidden || this.currentView !== 'events'
            || document.getElementById('events-detail-view').classList.contains('hidden')
            || this.evBusyHere(ev)) return;
        const writes = ev.writes;
        const current = this.startRequest('ev-refresh');
        let view;
        try {
            view = await api(`/events/${ev.id}`);
        } catch (err) {
            console.error('Failed to refresh the event:', err);  // the next tick tries again
            return;
        }
        if (!current() || this.ev !== ev || ev.writes !== writes || this.evBusyHere(ev)) return;
        ev.view = view;
        this.evRender();
    },

    evStart(fid) {
        const id = this.ev.id;
        this.evRun(fid, 'Starting…', () => api(`/events/${id}/fixtures/${fid}/start`, { method: 'POST' }));
    },

    evScoreValue(el) {
        const n = Number(el.value);
        return el.value !== '' && Number.isInteger(n) && n >= 0 && n <= 99 ? n : null;
    },

    // Debounced save: ~900 ms after both boxes hold a score from 0 to 99.
    evEdit(fid) {
        const ev = this.ev;
        const a = document.getElementById(`ev-a-${fid}`), b = document.getElementById(`ev-b-${fid}`);
        ev.drafts[fid] = { a: a.value, b: b.value };
        this.evUnschedule(ev, fid);
        const x = this.evScoreValue(a), y = this.evScoreValue(b);
        if (x === null || y === null) return;
        this.evSchedule(ev, fid, () => {
            const f = ev.view.fixtures.find(q => q.id === fid);
            if (f && f.result && f.result[0] === x && f.result[1] === y) { delete ev.drafts[fid]; delete ev.rows[fid]; if (this.ev === ev) this.evRender(); return; }
            this.evRun(fid, 'Saving…', async () => {
                // keepalive: a save flushed as the page closes still reaches the server.
                const view = await api(`/events/${ev.id}/fixtures/${fid}/score`, Object.assign(jsonOpts('PUT', { a: x, b: y }), { keepalive: true }));
                const d = ev.drafts[fid];
                // Keep the draft if more was typed while this save was in flight.
                if (d && Number(d.a) === x && Number(d.b) === y && d.a !== '' && d.b !== '') delete ev.drafts[fid];
                return view;
            }, ev);
        });
    },

    // Debounced save of one play-off game (same rules as evEdit, plus the game number).
    evEditGame(fid, k) {
        const ev = this.ev;
        const key = `${fid}g${k}`;
        const a = document.getElementById(`ev-a-${fid}-g${k}`), b = document.getElementById(`ev-b-${fid}-g${k}`);
        ev.drafts[key] = { a: a.value, b: b.value };
        this.evUnschedule(ev, key);
        const x = this.evScoreValue(a), y = this.evScoreValue(b);
        if (x === null || y === null) return;
        this.evSchedule(ev, key, () => {
            const f = ev.view.fixtures.find(q => q.id === fid);
            const g = f && f.games[k - 1];
            if (g && g.a === x && g.b === y) { delete ev.drafts[key]; delete ev.rows[fid]; if (this.ev === ev) this.evRender(); return; }
            this.evRun(fid, 'Saving…', async () => {
                const view = await api(`/events/${ev.id}/fixtures/${fid}/score`, Object.assign(jsonOpts('PUT', { game: k, a: x, b: y }), { keepalive: true }));
                const d = ev.drafts[key];
                if (d && Number(d.a) === x && Number(d.b) === y && d.a !== '' && d.b !== '') delete ev.drafts[key];
                return view;
            }, ev);
        });
    },

    // Two clicks: the first arms the button, the second deletes.
    evDelete(fid) {
        const ev = this.ev;
        const row = ev.rows[fid];
        clearTimeout(ev.timers['arm' + fid]);
        if (!row || row.kind !== 'arm') {
            ev.rows[fid] = { kind: 'arm' };
            ev.timers['arm' + fid] = setTimeout(() => {
                if (ev.rows[fid] && ev.rows[fid].kind === 'arm') { delete ev.rows[fid]; if (this.ev === ev) this.evRender(); }
            }, 4000);
            this.evRender();
            return;
        }
        delete ev.drafts[fid];
        this.evUnschedule(ev, fid);
        for (const k of Object.keys(ev.drafts).concat(Object.keys(ev.saves))) {
            if (k.startsWith(`${fid}g`)) { delete ev.drafts[k]; this.evUnschedule(ev, k); }
        }
        this.evRun(fid, 'Deleting…', () => api(`/events/${ev.id}/fixtures/${fid}`, { method: 'DELETE' }));
    },
});

// Printing from the event page (button or Ctrl+P) gives the sheet, not the whole app.
window.addEventListener('beforeprint', () => {
    const d = document.getElementById('events-detail-view');
    if (d && !d.classList.contains('hidden') && !document.getElementById('events').classList.contains('hidden')) document.body.classList.add('ev-printing');
});
window.addEventListener('afterprint', () => document.body.classList.remove('ev-printing'));

// Typed scores are sent at once when the page is hidden or closed; an open
// event is refreshed now and then, and as soon as the page is visible again.
const evRefreshQuietly = () => app.evRefresh().catch(err => console.error('Failed to refresh the event:', err));
document.addEventListener('visibilitychange', () => {
    if (document.hidden) app.evFlush();
    else evRefreshQuietly();
});
window.addEventListener('pagehide', () => app.evFlush());
setInterval(evRefreshQuietly, app.EV_REFRESH_MS);
