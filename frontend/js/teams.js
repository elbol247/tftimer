// Team balancer view and its weights.
Object.assign(app, {
    // ------------------------------------------------------------------
    // Teams (balancer)
    // ------------------------------------------------------------------
    TEAMS_DRAFT: 'tftimer-teams-draft',

    // Admin: balancer weights.
    WEIGHT_FIELDS: [
        ['same_side_pure', 'Two pure attackers or two pure defenders in one pair'],
        ['same_side_leaning', 'Two players leaning the same way, or a pure player with a partner leaning to the same side'],
        ['both_both', 'Two "both" players (neither covers a position by preference)'],
        ['bad_record', 'A pair whose record together is clearly bad (4+ matches, under 25% wins)'],
        ['clearly_better', 'How many points more even the best overall split must be before it is shown as a second option'],
    ],

    async loadWeights() {
        this.clearMessage('admin-weights-error');
        try {
            const res = await api('/teams/weights');
            this.weights = res.weights;
            this.weightDefaults = res.defaults;
            this.renderWeights();
        } catch (err) {
            this.showError('admin-weights-error', err.message);
        }
    },

    renderWeights() {
        document.getElementById('admin-weights-form').innerHTML = this.WEIGHT_FIELDS.map(([k, text]) => `
                <div class="teams-row">
                    <input type="number" id="weight-${k}" min="0" max="50" step="0.1" value="${esc(this.weights[k])}" aria-label="${esc(k)}">
                    <span><strong>${esc(k)}</strong> <span class="teams-muted">(default ${esc(this.weightDefaults[k])})</span><br><span class="teams-muted">${esc(text)}</span></span>
                </div>`).join('');
    },

    async saveWeights() {
        this.clearMessage('admin-weights-error');
        const patch = {};
        for (const [k] of this.WEIGHT_FIELDS) {
            const raw = document.getElementById('weight-' + k).value.trim();
            const v = Number(raw);
            if (raw === '' || !Number.isFinite(v)) {
                this.showError('admin-weights-error', `${k} must be a number.`);
                return;
            }
            if (v !== this.weights[k]) patch[k] = v;
        }
        if (Object.keys(patch).length === 0) {
            this.showSuccess('admin-weights-success', 'Nothing changed.');
            return;
        }
        try {
            const res = await api('/teams/weights', jsonOpts('PUT', patch));
            this.weights = res.weights;
            this.weightDefaults = res.defaults;
            this.renderWeights();
            this.showSuccess('admin-weights-success', 'Weights saved.');
        } catch (err) {
            this.showError('admin-weights-error', err.message);
        }
    },

    async resetWeights() {
        this.clearMessage('admin-weights-error');
        try {
            const res = await api('/teams/weights', { method: 'DELETE' });
            this.weights = res.weights;
            this.weightDefaults = res.defaults;
            this.renderWeights();
            this.showSuccess('admin-weights-success', 'Weights reset to the defaults.');
        } catch (err) {
            this.showError('admin-weights-error', err.message);
        }
    },

    // People are identified by a key: "p:<id>" for players, "g:<name>" for guests.
    teamsKey(ref) { return ref.player != null ? 'p:' + ref.player : 'g:' + ref.guest; },
    teamsRef(key) { return key.startsWith('p:') ? { player: Number(key.slice(2)) } : { guest: key.slice(2) }; },

    teamsPositionOptions(selected, blankLabel) {
        return `<option value=""${selected ? '' : ' selected'}>${esc(blankLabel)}</option>` +
            Object.entries(this.POSITION_LABELS).map(([v, l]) =>
                `<option value="${v}"${v === selected ? ' selected' : ''}>${esc(l)}</option>`).join('');
    },

    teamsSaveDraft() {
        const t = this.teams;
        try {
            localStorage.setItem(this.TEAMS_DRAFT, JSON.stringify({
                picked: t.picked, guests: t.guests, together: t.together, apart: t.apart,
                result: t.result, currentIdx: t.currentIdx,
            }));
        } catch (_) { /* storage full or blocked: the draft is a convenience only */ }
    },

    teamsLoadDraft() {
        const t = { picked: {}, guests: [], together: [], apart: [], result: null, currentIdx: 0 };
        try {
            const d = JSON.parse(localStorage.getItem(this.TEAMS_DRAFT) || 'null');
            if (d && typeof d === 'object') {
                const str = v => (typeof v === 'string' || typeof v === 'number' ? String(v) : '');
                if (d.picked && typeof d.picked === 'object' && !Array.isArray(d.picked)) {
                    Object.entries(d.picked).forEach(([id, pk]) => {
                        if (pk && typeof pk === 'object') t.picked[id] = { adjust: str(pk.adjust), position: str(pk.position) };
                    });
                }
                if (Array.isArray(d.guests)) {
                    t.guests = d.guests.filter(g => g && typeof g.name === 'string' && Number.isFinite(g.rating))
                        .map(g => ({ name: g.name, rating: g.rating, position: str(g.position) }));
                }
                const rule = r => Array.isArray(r) && r.length === 2 && r.every(x => typeof x === 'string');
                if (Array.isArray(d.together)) t.together = d.together.filter(rule);
                if (Array.isArray(d.apart)) t.apart = d.apart.filter(rule);
                if (this.teamsValidResult(d.result)) t.result = d.result;
                if (Number.isInteger(d.currentIdx)) t.currentIdx = d.currentIdx;
            }
        } catch (_) { /* unreadable draft: start empty */ }
        return t;
    },

    // A saved balancer result is drawn and re-sent as is: keep it only if it
    // has every field renderTeamsResult, teamsText and teamsBalance use.
    teamsValidResult(r) {
        const num = v => typeof v === 'number' && Number.isFinite(v);
        const member = m => m && typeof m.name === 'string' && num(m.rating) && m.ref && typeof m.ref === 'object';
        const team = x => x && num(x.number) && num(x.rating) && num(x.expected_wins)
            && Array.isArray(x.members) && x.members.length === (x.team7 ? 1 : 2) && x.members.every(member);
        const option = o => o && o.closest && num(o.closest.percent) && o.most_one_sided && num(o.most_one_sided.percent)
            && Array.isArray(o.teams) && o.teams.length > 0 && o.teams.every(team)
            && (o.team7_borrow == null || (Array.isArray(o.team7_borrow) && o.team7_borrow.every(n => typeof n === 'string')));
        return !!r && typeof r === 'object' && Array.isArray(r.options) && r.options.length > 0 && r.options.every(option)
            && (r.notes == null || Array.isArray(r.notes));
    },

    async loadTeamsView() {
        this.clearMessage('teams-error');
        if (!this.teams) {
            this.teams = this.teamsLoadDraft();
            document.getElementById('teams-guest-position').innerHTML = this.teamsPositionOptions('', 'Position unknown (both)');
        }
        try {
            const [players, elo] = await Promise.all([api('/players'), api('/elo/ratings')]);
            this.teams.players = (players || []).slice().sort((a, b) => a.name.localeCompare(b.name));
            this.teams.ratings = {};
            (elo.ratings || []).forEach(r => { this.teams.ratings[r.player.id] = r.rating; });
            this.teams.initial = elo.initial_rating;
            // Forget picked players that no longer exist.
            const ids = new Set(this.teams.players.map(p => String(p.id)));
            Object.keys(this.teams.picked).forEach(id => { if (!ids.has(id)) delete this.teams.picked[id]; });
        } catch (err) {
            this.teams.players = this.teams.players || [];
            this.teams.ratings = this.teams.ratings || {};
            this.showError('teams-error', 'Failed to load players: ' + err.message);
        }
        this.renderTeams();
    },

    teamsRating(id) {
        const r = this.teams.ratings[id];
        return r == null ? (this.teams.initial || 1200) : r;
    },

    // Everyone currently picked, as {key, name}.
    teamsPeople() {
        const t = this.teams;
        return [
            ...t.players.filter(p => t.picked[p.id]).map(p => ({ key: 'p:' + p.id, name: p.name })),
            ...t.guests.map(g => ({ key: 'g:' + g.name, name: g.name + ' (guest)' })),
        ];
    },

    renderTeams() {
        this.renderTeamsPeople();
        this.renderTeamsRules();
        this.renderTeamsResult();
    },

    renderTeamsPeople() {
        const t = this.teams;
        const row = p => {
            const pk = t.picked[p.id];
            const adj = pk ? `<details${pk.adjust || pk.position ? ' open' : ''}><summary>Adjust for this run</summary>
                    <div class="teams-row" style="margin-top: 6px;">
                        <input type="number" step="1" value="${esc(pk.adjust)}" placeholder="Elo +/-" aria-label="Elo adjustment for ${esc(p.name)}" onchange="app.teamsSetPicked(${p.id}, 'adjust', this.value)">
                        <select aria-label="Position for ${esc(p.name)} this run" onchange="app.teamsSetPicked(${p.id}, 'position', this.value)">${this.teamsPositionOptions(pk.position, 'Position as stored')}</select>
                    </div></details>` : '';
            return `<div class="teams-person">
                    <label><input type="checkbox" ${pk ? 'checked' : ''} onchange="app.teamsTogglePlayer(${p.id}, this.checked)">
                    <strong>${esc(p.name)}</strong>
                    <span class="teams-muted">Elo ${Math.round(this.teamsRating(p.id))} · ${esc(this.POSITION_LABELS[p.position] || 'Both (not set)')}</span></label>${adj}</div>`;
        };
        document.getElementById('teams-people').innerHTML = t.players.length
            ? t.players.map(row).join('') : '<p class="teams-muted">No players yet.</p>';
        document.getElementById('teams-count').textContent = `(${this.teamsPeople().length} picked)`;
        document.getElementById('teams-guests').innerHTML = t.guests.map((g, i) => `
                <div class="teams-row">
                    <strong>${esc(g.name)}</strong> <span class="teams-muted">guest</span>
                    <input type="number" step="1" value="${esc(g.rating)}" aria-label="Elo of ${esc(g.name)}" onchange="app.teamsSetGuest(${i}, 'rating', this.value)">
                    <select aria-label="Position of ${esc(g.name)}" onchange="app.teamsSetGuest(${i}, 'position', this.value)">${this.teamsPositionOptions(g.position || '', 'Position unknown (both)')}</select>
                    <button type="button" class="secondary" onclick="app.teamsRemoveGuest(${i})">Remove</button>
                </div>`).join('') || '<p class="teams-muted" style="margin: 0 0 8px;">No guests.</p>';
    },

    renderTeamsRules() {
        const t = this.teams;
        const people = this.teamsPeople();
        const sel = (kind, i, side, val) => `<select aria-label="${kind} rule ${i + 1}, person ${side + 1}" onchange="app.teamsSetRule('${kind}', ${i}, ${side}, this.value)">
                <option value="">Choose…</option>${people.map(p => `<option value="${esc(p.key)}"${p.key === val ? ' selected' : ''}>${esc(p.name)}</option>`).join('')}</select>`;
        const block = (kind, title) => t[kind].map((r, i) => `
                <div class="teams-row"><strong style="min-width: 90px;">${title}</strong>${sel(kind, i, 0, r[0])} and ${sel(kind, i, 1, r[1])}
                    <button type="button" class="secondary" onclick="app.teamsRemoveRule('${kind}', ${i})">Remove</button></div>`).join('');
        document.getElementById('teams-rules').innerHTML = block('together', 'Keep together') + block('apart', 'Keep apart')
            || '<p class="teams-muted" style="margin: 0 0 8px;">No rules.</p>';
    },

    teamsTogglePlayer(id, on) {
        const t = this.teams;
        if (on) t.picked[id] = { adjust: '', position: '' };
        else delete t.picked[id];
        this.renderTeamsPeople();
        this.renderTeamsRules();
        this.teamsSaveDraft();
    },

    teamsSetPicked(id, field, value) {
        if (!this.teams.picked[id]) return;
        this.teams.picked[id][field] = value;
        this.teamsSaveDraft();
    },

    teamsSetGuest(i, field, value) {
        const g = this.teams.guests[i];
        if (!g) return;
        if (field === 'rating') {
            const n = Number(value);
            if (value.trim() === '' || !Number.isFinite(n)) { this.renderTeamsPeople(); return; }
            g.rating = n;
        } else {
            g.position = value;
        }
        this.teamsSaveDraft();
    },

    teamsAddGuest(e) {
        e.preventDefault();
        this.clearMessage('teams-error');
        const t = this.teams;
        const name = document.getElementById('teams-guest-name').value.trim();
        if (!name) { this.showError('teams-error', 'A guest needs a name.'); return; }
        const lower = name.toLowerCase();
        if (t.guests.some(g => g.name.toLowerCase() === lower)
            || t.players.some(p => p.name.toLowerCase() === lower)) {
            this.showError('teams-error', `${name} is already on the list.`);
            return;
        }
        const level = document.getElementById('teams-guest-level').value;
        const raw = level === 'exact' ? document.getElementById('teams-guest-exact').value : level;
        const rating = raw.trim() === '' ? NaN : Number(raw);
        if (!Number.isFinite(rating)) { this.showError('teams-error', 'The guest\'s Elo must be a number.'); return; }
        t.guests.push({ name, rating, position: document.getElementById('teams-guest-position').value });
        document.getElementById('teams-guest-name').value = '';
        this.renderTeamsPeople();
        this.renderTeamsRules();
        this.teamsSaveDraft();
    },

    teamsRemoveGuest(i) {
        const t = this.teams;
        const [g] = t.guests.splice(i, 1);
        if (g) {
            const key = 'g:' + g.name;
            t.together = t.together.filter(r => !r.includes(key));
            t.apart = t.apart.filter(r => !r.includes(key));
        }
        this.renderTeamsPeople();
        this.renderTeamsRules();
        this.teamsSaveDraft();
    },

    teamsAddRule(kind) {
        this.teams[kind].push(['', '']);
        this.renderTeamsRules();
        this.teamsSaveDraft();
    },

    teamsSetRule(kind, i, side, value) {
        if (this.teams[kind][i]) this.teams[kind][i][side] = value;
        this.teamsSaveDraft();
    },

    teamsRemoveRule(kind, i) {
        this.teams[kind].splice(i, 1);
        this.renderTeamsRules();
        this.teamsSaveDraft();
    },

    async teamsBalance(rebalance) {
        this.clearMessage('teams-error');
        const t = this.teams;
        const players = [];
        for (const p of t.players) {
            const pk = t.picked[p.id];
            if (!pk) continue;
            const item = { id: p.id };
            if (String(pk.adjust).trim() !== '') {
                const n = Number(pk.adjust);
                if (!Number.isFinite(n)) { this.showError('teams-error', `The Elo adjustment for ${p.name} must be a number.`); return; }
                item.rating_adjust = n;
            }
            if (pk.position) item.position = pk.position;
            players.push(item);
        }
        const guests = t.guests.map(g => {
            const item = { name: g.name, rating: g.rating };
            if (g.position) item.position = g.position;
            return item;
        });
        const present = new Set(this.teamsPeople().map(p => p.key));
        const rules = list => list.filter(r => r[0] && r[1] && r[0] !== r[1] && present.has(r[0]) && present.has(r[1]))
            .map(r => [this.teamsRef(r[0]), this.teamsRef(r[1])]);
        const body = { players, guests, together: rules(t.together), apart: rules(t.apart) };
        if (rebalance && t.result) {
            const opt = t.result.options[t.currentIdx] || t.result.options[0];
            const pairs = opt.teams.filter(x => !x.team7).map(x => [x.members[0].ref, x.members[1].ref]);
            const t7 = opt.teams.find(x => x.team7);
            body.current = { pairs, team7: t7 ? t7.members[0].ref : null };
        }
        const btns = ['teams-balance-btn', 'teams-rebalance-btn'].map(id => document.getElementById(id));
        btns.forEach(b => { b.disabled = true; });
        try {
            t.result = await api('/teams/balance', jsonOpts('POST', body));
            t.currentIdx = 0;
            this.teamsSaveDraft();
            this.renderTeamsResult();
        } catch (err) {
            this.showError('teams-error', err.message);
            this.renderTeamsResult();
        } finally {
            btns[0].disabled = false;
            btns[1].disabled = !t.result;
        }
    },

    teamsOptionTitle(opt, i) {
        if (opt.kind === 'no_clash') return 'Best without same-side pairs';
        if (opt.kind === 'best_overall') return 'More even, with same-side pairs';
        return `Split ${i + 1}`;
    },

    teamsMemberText(m) {
        return `${m.name} (${this.POSITION_LABELS[m.position] || m.position}, ${Math.round(m.rating)})`;
    },

    renderTeamsResult() {
        const t = this.teams;
        const box = document.getElementById('teams-results');
        document.getElementById('teams-rebalance-btn').disabled = !t.result;
        if (!t.result) { box.innerHTML = ''; return; }
        if (t.currentIdx >= t.result.options.length) t.currentIdx = 0;
        const card = (opt, i) => {
            const teams = opt.teams.map(x => {
                const badges = [
                    x.same_side ? '<span class="teams-badge warn">same side</span>' : '',
                    x.bad_record && x.record ? `<span class="teams-badge bad">bad record ${x.record.wins}–${x.record.losses}</span>` : '',
                    x.kept ? '<span class="teams-badge ok">kept</span>' : '',
                ].join('');
                const who = x.team7
                    ? `${esc(this.teamsMemberText(x.members[0]))} + a borrowed partner each match`
                    : x.members.map(m => esc(this.teamsMemberText(m))).join(' + ');
                return `<div class="teams-team"><strong>Team ${x.number}</strong>: ${who}<br>
                        <span class="teams-muted">Team Elo ${Math.round(x.rating)} · expected wins ${x.expected_wins.toFixed(1)}</span><br>${badges}</div>`;
            }).join('');
            const borrow = opt.team7_borrow && opt.team7_borrow.length
                ? `<div class="teams-team">Good borrowed partners: ${opt.team7_borrow.map(esc).join(', ')}</div>` : '';
            return `<div class="teams-card${i === t.currentIdx ? ' current' : ''}">
                    <h3 style="margin-bottom: 4px;">${esc(this.teamsOptionTitle(opt, i))}</h3>
                    <div class="teams-muted" style="margin-bottom: 8px;">Closest ${opt.closest.percent.toFixed(1)}% · most one-sided ${opt.most_one_sided.percent.toFixed(1)}%</div>
                    ${teams}${borrow}
                    <div class="teams-row" style="margin-top: 10px;">
                        <label class="teams-muted"><input type="radio" name="teams-current" ${i === t.currentIdx ? 'checked' : ''} onchange="app.teamsSetCurrent(${i})"> Use as current</label>
                        <button type="button" class="secondary" onclick="app.teamsCopy(${i}, this)">Copy as text</button>
                        <button type="button" class="primary admin-only" onclick="app.evUseTeams(${i})">Use for an event</button>
                    </div></div>`;
        };
        const notes = (t.result.notes || []).map(n => `<li>${esc(n)}</li>`).join('');
        box.innerHTML = `${notes ? `<div class="card"><ul style="margin: 0; padding-left: 20px;">${notes}</ul></div>` : ''}
                <div class="teams-options">${t.result.options.map(card).join('')}</div>`;
    },

    teamsSetCurrent(i) {
        this.teams.currentIdx = i;
        this.teamsSaveDraft();
        this.renderTeamsResult();
    },

    teamsText(opt, i) {
        const lines = [this.teamsOptionTitle(opt, i),
            `Closest ${opt.closest.percent.toFixed(1)}%, most one-sided ${opt.most_one_sided.percent.toFixed(1)}%`];
        opt.teams.forEach(x => {
            const who = x.team7
                ? `${this.teamsMemberText(x.members[0])} + a borrowed partner each match`
                : x.members.map(m => this.teamsMemberText(m)).join(' + ');
            const flags = [x.same_side ? 'same side' : '', x.bad_record && x.record ? `bad record ${x.record.wins}-${x.record.losses}` : ''].filter(Boolean);
            lines.push(`Team ${x.number}: ${who} - Elo ${Math.round(x.rating)}, expected wins ${x.expected_wins.toFixed(1)}${flags.length ? ' [' + flags.join(', ') + ']' : ''}`);
        });
        if (opt.team7_borrow && opt.team7_borrow.length) lines.push('Good borrowed partners: ' + opt.team7_borrow.join(', '));
        return lines.join('\n');
    },

    async teamsCopy(i, btn) {
        const opt = this.teams.result.options[i];
        if (await copyText(this.teamsText(opt, i))) btn.textContent = 'Copied';
        else this.showError('teams-error', 'Copy failed; the browser blocked clipboard access.');
    },
});
