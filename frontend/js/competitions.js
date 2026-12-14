// Seasons and tournaments: pickers, banners, management view.
Object.assign(app, {
    competitionLabel(c) {
        if (c.kind === 'season') return `Season: ${c.name}${c.current ? ' (current)' : ''}`;
        return `Tournament: ${c.name} (${c.ended_at ? 'finished' : 'active'})`;
    },

    competitionBanner(data) {
        if (!data.competition) return '';
        return `<p style="color: #666; margin-bottom: 5px;">Showing: <strong>${esc(this.competitionLabel(data.competition))}</strong> — Elo here starts at 1200 for this competition only.</p>`;
    },

    async loadCompetitions() {
        try {
            this.competitions = await api('/competitions');
            this.renderCompetitionPickers();
        } catch (err) {
            console.error('Failed to load competitions:', err);
            this.showError('competitions-error', 'Failed to load seasons and tournaments: ' + err.message);
        }
    },

    // Seasons (newest first) then tournaments; value = competition id.
    renderCompetitionPickers() {
        const seasons = this.competitions.filter(c => c.kind === 'season');
        const tournaments = this.competitions.filter(c => c.kind === 'tournament');
        const options = '<option value="">All Time</option>' +
            [...seasons, ...tournaments]
                .map(c => `<option value="${c.id}">${esc(this.competitionLabel(c))}</option>`)
                .join('');
        // Default to the current season (All Time if there is none). A
        // picker keeps following the current season until the user picks
        // something in it; after that their choice is kept.
        const current = seasons.find(c => c.current);
        document.querySelectorAll('.competition-picker').forEach(sel => {
            if (!sel.dataset.bound) {
                sel.dataset.bound = '1';
                sel.addEventListener('change', () => { sel.dataset.picked = '1'; });
            }
            const keep = sel.dataset.picked ? sel.value : (current ? String(current.id) : '');
            sel.innerHTML = options;
            sel.value = [...sel.options].some(o => o.value === keep) ? keep : '';
        });

        const create = document.getElementById('session-tournament');
        const keep = create.value;
        create.innerHTML = '<option value="">None</option>' + tournaments
            .filter(t => !t.ended_at)
            .map(t => `<option value="${t.id}">${esc(t.name)}</option>`)
            .join('');
        if (keep && [...create.options].some(o => o.value === keep)) create.value = keep;
    },

    // Options for the session modal: active tournaments first, then finished.
    tournamentOptions(selectedId) {
        const tournaments = this.competitions.filter(c => c.kind === 'tournament');
        const ordered = [...tournaments.filter(t => !t.ended_at), ...tournaments.filter(t => t.ended_at)];
        return `<option value="" ${selectedId ? '' : 'selected'}>None</option>` + ordered
            .map(t => `<option value="${t.id}" ${t.id === selectedId ? 'selected' : ''}>${esc(t.name)}${t.ended_at ? ' (finished)' : ''}</option>`)
            .join('');
    },

    async loadCompetitionsView() {
        await this.loadCompetitions();
        const container = document.getElementById('competitions-list');
        if (this.competitions.length === 0) {
            container.innerHTML = '<p style="color: #666;">No seasons or tournaments yet.</p>';
            return;
        }
        const now = localDateTime();
        const seasonStatus = c => {
            if (c.current) return '<strong style="color: #28a745;">current</strong>';
            if (c.starts_at > now) return 'upcoming';
            return c.ends_at ? `ended ${esc(c.ends_at.slice(0, 10))}` : 'upcoming';
        };
        const row = c => {
            const status = c.kind === 'season'
                ? seasonStatus(c)
                : (c.ended_at ? `finished ${esc(c.ended_at.slice(0, 10))}` : '<strong style="color: #28a745;">active</strong>');
            const finish = c.kind === 'tournament'
                ? `<button class="secondary" onclick="app.updateCompetition(${c.id}, { ended_at: ${c.ended_at ? 'null' : "'now'"} })">${c.ended_at ? 'Reopen' : 'Finish'}</button>`
                : '';
            return `<tr>
                    <td>${c.kind === 'season' ? 'Season' : 'Tournament'}</td>
                    <td style="font-weight: 500;">${esc(c.name)}</td>
                    <td>${esc(c.starts_at.slice(0, 10))}</td>
                    <td>${status}</td>
                    <td class="admin-only" style="white-space: nowrap;">
                        <button class="secondary" onclick="app.renameCompetition(${c.id})">Rename</button>
                        ${finish}
                        <button class="danger" onclick="app.deleteCompetition(${c.id})">Delete</button>
                    </td>
                </tr>`;
        };
        container.innerHTML = `<div class="table-scroll"><table class="player-stats-table">
                <thead><tr><th>Type</th><th>Name</th><th>Starts</th><th>Status</th><th class="admin-only"></th></tr></thead>
                <tbody>${this.competitions.map(row).join('')}</tbody>
            </table></div>`;
    },

    async createCompetition(e, kind) {
        e.preventDefault();
        const submitBtn = e.target.querySelector('button[type="submit"]');
        if (submitBtn && submitBtn.disabled) return;
        document.getElementById('competitions-error').classList.add('hidden');
        const name = document.getElementById(`new-${kind}-name`).value.trim();
        const start = document.getElementById(`new-${kind}-start`).value;
        if (!name) {
            this.showError('competitions-error', 'Please enter a name.');
            return;
        }
        const payload = { kind, name };
        if (start) payload.starts_at = start;
        if (submitBtn) submitBtn.disabled = true;
        try {
            await api('/competitions', jsonOpts('POST', payload));
            document.getElementById(`new-${kind}-name`).value = '';
            document.getElementById(`new-${kind}-start`).value = '';
            await this.loadCompetitionsView();
        } catch (err) {
            this.showError('competitions-error', err.message);
        } finally {
            if (submitBtn) submitBtn.disabled = false;
        }
    },

    // `{ ended_at: 'now' }` finishes a tournament at the current local time.
    async updateCompetition(id, patch) {
        document.getElementById('competitions-error').classList.add('hidden');
        if (patch.ended_at === 'now') {
            patch.ended_at = localDateTime();
        }
        try {
            await api(`/competitions/${id}`, jsonOpts('PATCH', patch));
            await this.loadCompetitionsView();
        } catch (err) {
            this.showError('competitions-error', err.message);
        }
    },

    async renameCompetition(id) {
        const c = this.competitions.find(x => x.id === id);
        const name = prompt('New name:', c ? c.name : '');
        if (name === null || !name.trim()) return;
        await this.updateCompetition(id, { name: name.trim() });
    },

    async deleteCompetition(id) {
        const c = this.competitions.find(x => x.id === id);
        const what = c && c.kind === 'tournament'
            ? 'Its sessions will be detached from it (they stay in their season and All Time).'
            : 'Its sessions will fall into the previous season.';
        if (!confirm(`Delete "${c ? c.name : id}"? ${what}`)) return;
        document.getElementById('competitions-error').classList.add('hidden');
        try {
            await api(`/competitions/${id}`, { method: 'DELETE' });
            await this.loadCompetitionsView();
        } catch (err) {
            this.showError('competitions-error', err.message);
        }
    },
});
