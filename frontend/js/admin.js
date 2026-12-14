// Admin view: API keys and match review.
Object.assign(app, {
    async loadAdminView() {
        this.clearMessage('admin-error');
        await Promise.all([this.loadKeys(), this.loadRecent(), this.loadKeyPlayers(), this.loadWeights()]);
    },

    async loadKeyPlayers() {
        try {
            const players = await api('/players');
            const sel = document.getElementById('new-key-player');
            const current = sel.value;
            sel.innerHTML = '<option value="">None</option>' + players
                .map(p => `<option value="${p.id}">${esc(p.name)}</option>`).join('');
            sel.value = current;
        } catch (err) {
            this.showError('admin-error', err.message);
        }
    },

    async loadKeys() {
        try {
            this.keys = await api('/keys');
        } catch (err) {
            this.showError('admin-error', err.message);
            return;
        }
        this.revokeArmed = null;
        this.renderKeys();
    },

    renderKeys() {
        const row = k => {
            const active = !k.revoked_at;
            const actions = active ? `
                    <button type="button" class="secondary" onclick="app.reissueKey(${k.id})">Reissue</button>
                    <button type="button" class="danger" onclick="app.revokeKey(${k.id})">${this.revokeArmed === k.id ? 'Click again to confirm' : 'Revoke'}</button>` : '';
            return `<tr>
                    <td style="font-weight: 500;">${esc(k.name)}</td>
                    <td>${esc(k.role)}</td>
                    <td>${esc(k.player_name || '')}</td>
                    <td>${esc(formatTimestamp(k.created_at))}</td>
                    <td>${active ? '<strong style="color: #28a745;">active</strong>' : `revoked ${esc(formatTimestamp(k.revoked_at))}`}</td>
                    <td style="white-space: nowrap;">${actions}</td>
                </tr>`;
        };
        document.getElementById('admin-keys-list').innerHTML = `<div class="table-scroll"><table class="player-stats-table">
                <thead><tr><th>Name</th><th>Role</th><th>Player</th><th>Created</th><th>Status</th><th></th></tr></thead>
                <tbody>${(this.keys || []).map(row).join('')}</tbody>
            </table></div>`;
    },

    showNewKey(name, apiKey) {
        const box = document.getElementById('admin-key-shown');
        box.innerHTML = `<div class="key-box">
                <strong>Key for ${esc(name)}</strong>
                <code id="admin-key-text">${esc(apiKey)}</code>
                <button type="button" class="primary" id="admin-key-copy">Copy</button>
                <div style="margin-top: 8px;">Shown once — send it to ${esc(name)} now.</div>
            </div>`;
        document.getElementById('admin-key-copy').addEventListener('click', async e => {
            const btn = e.currentTarget;
            if (await copyText(apiKey)) btn.textContent = 'Copied';
            else this.showError('admin-error', 'Copy failed; select the key and copy it manually.');
        });
    },

    async createKey(e) {
        e.preventDefault();
        const submitBtn = e.target.querySelector('button[type="submit"]');
        if (submitBtn && submitBtn.disabled) return;
        this.clearMessage('admin-error');
        const name = document.getElementById('new-key-name').value.trim();
        const role = document.getElementById('new-key-role').value;
        const player = document.getElementById('new-key-player').value;
        if (!name) { this.showError('admin-error', 'Please enter a name.'); return; }
        const payload = { name, role };
        if (player) payload.player_id = parseInt(player);
        if (submitBtn) submitBtn.disabled = true;
        try {
            const res = await api('/keys', jsonOpts('POST', payload));
            document.getElementById('new-key-name').value = '';
            this.showNewKey(res.key.name, res.api_key);
            await this.loadKeys();
        } catch (err) {
            this.showError('admin-error', err.message);
        } finally {
            if (submitBtn) submitBtn.disabled = false;
        }
    },

    async reissueKey(id) {
        this.clearMessage('admin-error');
        const k = (this.keys || []).find(x => x.id === id);
        try {
            const res = await api(`/keys/${id}/reissue`, { method: 'POST' });
            // Reissuing your own key kills the one this browser holds: keep it signed in.
            if (this.me && id === this.me.id) localStorage.setItem(KEY_STORAGE, res.api_key);
            this.showNewKey(k ? k.name : `#${id}`, res.api_key);
        } catch (err) {
            this.showError('admin-error', err.message);
        }
    },

    async revokeKey(id) {
        this.clearMessage('admin-error');
        if (this.revokeArmed !== id) {
            this.revokeArmed = id;
            this.renderKeys();
            return;
        }
        this.revokeArmed = null;
        try {
            await api(`/keys/${id}`, { method: 'DELETE' });
        } catch (err) {
            this.showError('admin-error', err.message);
        }
        await this.loadKeys();
    },

    async loadRecent() {
        try {
            this.recent = await api('/review/recent?limit=50');
        } catch (err) {
            this.showError('admin-error', err.message);
            return;
        }
        const rows = this.recent.map(r => {
            const score = r.score ? `${r.score.team1} - ${r.score.team2}` : '–';
            return `<tr class="${r.reviewed ? '' : 'unreviewed'}">
                    <td>${esc(formatTimestamp(r.entered_at))}</td>
                    <td>${esc(r.entered_by ? r.entered_by.name : '—')}</td>
                    <td><button type="button" class="link-btn" onclick="app.showSessionDetail(${r.session_id})">Session #${r.session_id}</button></td>
                    <td>${this.teamNames(r.team1)} vs ${this.teamNames(r.team2)}</td>
                    <td>${esc(score)}</td>
                    <td>${r.reviewed ? '✓' : `<button type="button" class="secondary" onclick="app.markReviewed(${r.match_id})">Reviewed</button>`}</td>
                </tr>`;
        }).join('');
        document.getElementById('admin-recent-list').innerHTML = this.recent.length
            ? `<div class="table-scroll"><table class="player-stats-table">
                    <thead><tr><th>When</th><th>Entered by</th><th>Session</th><th>Teams</th><th>Score</th><th>Reviewed</th></tr></thead>
                    <tbody>${rows}</tbody></table></div>`
            : '<p style="color: #666;">No recent entries.</p>';
    },

    async markReviewed(matchId) {
        await this.postReviewed([matchId]);
    },

    async markAllReviewed() {
        const ids = (this.recent || []).filter(r => !r.reviewed).map(r => r.match_id);
        if (ids.length) await this.postReviewed(ids);
    },

    async postReviewed(ids) {
        this.clearMessage('admin-error');
        try {
            await api('/review/matches', jsonOpts('POST', { ids }));
        } catch (err) {
            this.showError('admin-error', err.message);
        }
        await this.loadRecent();
    },

    // ------------------------------------------------ seasons & tournaments
});
