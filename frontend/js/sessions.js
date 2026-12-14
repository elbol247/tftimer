// Sessions: new-session form, session list and detail, matches, lineup.
Object.assign(app, {
    async createSession(e) {
        e.preventDefault();
        const submitBtn = e.target.querySelector('button[type="submit"]');
        if (submitBtn && submitBtn.disabled) return;
        document.getElementById('create-error').classList.add('hidden');

        const team1Input = document.getElementById('team1-input').value;
        const team2Input = document.getElementById('team2-input').value;
        const durationInput = document.getElementById('duration-input').value;

        const team1 = team1Input.split(',').map(s => s.trim()).filter(s => s.length > 0);
        const team2 = team2Input.split(',').map(s => s.trim()).filter(s => s.length > 0);

        if (team1.length === 0 || team2.length === 0) {
            this.showError('create-error', 'Both teams need at least one player.');
            return;
        }

        const payload = { team1, team2 };
        if (durationInput.trim()) payload.duration = durationInput.trim();
        const tournamentId = document.getElementById('session-tournament').value;
        if (tournamentId) payload.tournament_id = parseInt(tournamentId);

        if (submitBtn) submitBtn.disabled = true;
        try {
            const created = await api('/sessions', jsonOpts('POST', payload));

            this.showSuccess('create-success', 'Session created successfully!');
            document.getElementById('team1-input').value = '';
            document.getElementById('team2-input').value = '';
            document.getElementById('duration-input').value = '';
            document.getElementById('session-tournament').value = '';

            // A new session changes the list and the stats.
            await this.refreshAll();

            // Jump straight into the new session. The Create view is what
            // the user sees, so a failure is reported there.
            await this.showSessionDetail(created.id, 'create-error');
        } catch (err) {
            this.showError('create-error', err.message);
        } finally {
            if (submitBtn) submitBtn.disabled = false;
        }
    },

    // Sessions are shown SESSIONS_PAGE at a time; "Load more" grows the
    // page count, and a reload keeps what is already shown.
    sessionsPage: 1,

    async loadSessions() {
        const current = this.startRequest('sessions');
        const SESSIONS_PAGE = 20;
        const playerId = document.getElementById('sessions-player-filter').value;
        const qs = new URLSearchParams({ limit: String(SESSIONS_PAGE * this.sessionsPage) });
        if (playerId) qs.set('player_id', playerId);
        try {
            const { data: sessions, total } = await api(`/sessions?${qs}`, { withTotal: true });
            if (!current()) return;
            this.sessions = sessions;
            document.getElementById('sessions-error').classList.add('hidden');

            const container = document.getElementById('sessions-list');
            container.innerHTML = this.sessions.length === 0
                ? (playerId ? '<p>No sessions with this player.</p>' : '<p>No sessions yet. Create one to get started!</p>')
                : this.sessions.map(s => this.renderSessionCard(s)).join('');
            const count = total == null ? this.sessions.length : total;
            document.getElementById('sessions-count').textContent =
                `Showing ${this.sessions.length} of ${count} session${count === 1 ? '' : 's'}`;
            document.getElementById('sessions-more').classList.toggle('hidden', this.sessions.length >= count);

            // Reload players after sessions to keep the list up-to-date
            // (also when the list is empty, so stale chips go away).
            await this.loadPlayers();
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load sessions:', err);
            this.showError('sessions-error', 'Failed to load sessions: ' + err.message);
        }
    },

    async loadPlayers() {
        try {
            const players = await api('/players');
            this.players = players || [];

            // The filters follow the list, also when it became empty.
            this.populateSessionsPlayerFilter(this.players);
            this.populateTeamPlayerFilter(this.players);

            const container = document.getElementById('existing-players-container');
            container.innerHTML = this.players.length === 0
                ? '<p style="color: #666; margin: 0;">No players yet. Create a session to add players!</p>'
                : this.renderPlayers(this.players);
        } catch (err) {
            console.error('Failed to load players:', err);
            const container = document.getElementById('existing-players-container');
            container.innerHTML = `<p style="color: #dc3545; margin: 0;">Failed to load players: ${esc(err.message)}</p>`;
        }
    },

    populateSessionsPlayerFilter(players) {
        const sel = document.getElementById('sessions-player-filter');
        const keep = sel.value;
        sel.innerHTML = '<option value="">All players</option>' + players.slice()
            .sort((a, b) => a.name.localeCompare(b.name))
            .map(p => `<option value="${p.id}">${esc(p.name)}</option>`).join('');
        // A merged/deleted player falls back to "All players".
        sel.value = players.some(p => String(p.id) === keep) ? keep : '';
    },

    populateTeamPlayerFilter(players) {
        const dropdown = document.getElementById('team-player-filter');
        if (!dropdown) return;

        // Get current selected value to preserve it
        const currentSelection = dropdown.value;

        // Clear existing options except the first one
        while (dropdown.options.length > 1) {
            dropdown.remove(1);
        }

        // Add players to dropdown
        const playerNames = players.map(p => p.name).sort();
        playerNames.forEach(name => {
            const option = document.createElement('option');
            option.value = name;
            option.textContent = name;
            dropdown.appendChild(option);
        });

        // Restore previous selection if it exists
        if (currentSelection && Array.from(dropdown.options).some(opt => opt.value === currentSelection)) {
            dropdown.value = currentSelection;
        }
    },

    renderPlayers(players) {
        // Collect all unique players from sessions and stats
        const playerNames = new Set();

        // Add players from sessions
        this.sessions.forEach(session => {
            session.team1.forEach(p => playerNames.add(p.name));
            session.team2.forEach(p => playerNames.add(p.name));
        });

        // Add players from the players endpoint
        players.forEach(p => playerNames.add(p.name));

        const uniquePlayers = Array.from(playerNames).sort();

        // Get currently selected players from inputs
        const team1Players = document.getElementById('team1-input').value
            .split(',').map(s => s.trim()).filter(s => s.length > 0);
        const team2Players = document.getElementById('team2-input').value
            .split(',').map(s => s.trim()).filter(s => s.length > 0);

        if (uniquePlayers.length === 0) {
            return '<p style="color: #666; margin: 0;">No players yet. Create a session to add players!</p>';
        }

        return `<div class="player-list" style="flex-direction: column; gap: 8px;">
                ${uniquePlayers.map(player => {
                const inTeam1 = team1Players.includes(player);
                const inTeam2 = team2Players.includes(player);

                // Membership shows as text ("1"/"2"), not just colour.
                const badges =
                    (inTeam1 ? '<span class="team-badge t1" title="In Team 1">1</span>' : '') +
                    (inTeam2 ? '<span class="team-badge t2" title="In Team 2">2</span>' : '');
                const name = esc(player);

                // Name travels in data-name; handlers are delegated (see init).
                return '<span class="player-chip pickable" data-name="' + name + '" title="Click to add to Team 1 | Right-click to add to Team 2">' +
                    badges + '<span>' + name + '</span>' +
                    '<button type="button" class="chip-add" data-team="1" aria-label="Add ' + name + ' to Team 1">+1</button>' +
                    '<button type="button" class="chip-add" data-team="2" aria-label="Add ' + name + ' to Team 2">+2</button>' +
                '</span>';
            }).join('')}
            </div>`;
    },

    addPlayerToTeam(team, playerName) {
        const input = document.getElementById(`team${team}-input`);
        const players = input.value.split(',').map(s => s.trim()).filter(s => s.length > 0);

        if (!players.includes(playerName)) {
            players.push(playerName);
            input.value = players.join(', ');
        }

        // Refresh the player list to show the team badges
        this.updatePlayerList();
    },

    // The list was re-rendered; give the pressed +1/+2 button its focus back.
    focusChipButton(playerName, team) {
        const chip = [...document.querySelectorAll('#existing-players-container .player-chip[data-name]')]
            .find(c => c.dataset.name === playerName);
        const btn = chip && chip.querySelector(`.chip-add[data-team="${team}"]`);
        if (btn) btn.focus();
    },

    updatePlayerList() {
        // Re-render the player list to update checkmarks, from the cached
        // /players response (renderPlayers also adds the session players).
        const container = document.getElementById('existing-players-container');
        container.innerHTML = this.renderPlayers(this.players);
    },

    renderSessionCard(session) {
        const started = esc(formatTimestamp(session.started_at));
        const duration = esc(session.duration || 'Ongoing');
        const lineup = this.lineupOf(session);
        const team1Str = this.teamNames(lineup.team1);
        const team2Str = this.teamNames(lineup.team2);

        return `<div class="session-card" role="button" tabindex="0" data-session-id="${session.id}" aria-label="Open session #${session.id}">
                <h3>Session #${session.id}</h3>
                <div class="session-meta">
                    <span>📅 ${started}</span>
                    <span>⏱️ ${duration}</span>
                    <span>${session.match_count} ${session.match_count === 1 ? 'match' : 'matches'}</span>
                    ${session.tournament_name ? `<span>🏆 ${esc(session.tournament_name)}</span>` : ''}
                </div>
                <div class="player-list">
                    <span class="player-chip" style="background: #e3f2fd;">Team 1: ${team1Str}</span>
                    <span class="player-chip" style="background: #ffebee;">Team 2: ${team2Str}</span>
                </div>
            </div>`;
    },

    // errorId is where a load failure is shown: the sessions list when the
    // modal is closed, the match form error when it is open, or the
    // caller's own (visible) element.
    async showSessionDetail(id, errorId) {
        const token = ++this._detailToken;
        const modalOpen = this.isModalOpen('session-modal');
        const failTo = errorId || (modalOpen ? 'match-error' : 'sessions-error');
        // Fetch full session details with matches from the server
        let session;
        let avgMatchTime = null;
        let matchCount = 0;
        try {
            const data = await api(`/sessions/${id}`);
            session = data.session;

            // Merge matches into session object if not already present
            if (data.matches && !session.matches) {
                session.matches = data.matches;
            }
            // Average match length (derived from session duration / match count)
            avgMatchTime = data.avg_match_time || null;
            // Ratings and win chances shown here are this season's Elo
            // (null before the first season: global Elo).
            session.elo_season = data.elo_season || null;
            matchCount = data.match_count != null ? data.match_count : (session.matches ? session.matches.length : 0);
        } catch (err) {
            console.error('Failed to load session details:', err);
            if (token === this._detailToken) {
                this.showError(failTo, 'Failed to load session details: ' + err.message);
            }
            return;
        }

        // Another session was opened (or the modal closed) meanwhile.
        if (token !== this._detailToken || !session) return;

        const started = esc(formatTimestamp(session.started_at));
        const duration = esc(session.duration || 'Ongoing');

        // Set matches count in tab
        const matchesCount = session.matches ? session.matches.length : 0;
        document.getElementById('matches-count').textContent = matchesCount;

        // Average match length badge for the overview tab
        const avgMatchHtml = (avgMatchTime && matchCount > 0) ? `
                <span>⚡ Avg Match: ${esc(avgMatchTime)}</span>
            ` : '';

        // Fetch ratings data for this session
        let matchRatings = {};
        try {
            matchRatings = await api(`/sessions/${id}/ratings`);
        } catch (err) {
            console.error('Failed to load match ratings:', err);
        }
        if (token !== this._detailToken) return;

        // Build a player_id -> rating lookup for each match so ratings can be
        // shown inline in the match cards.
        const getMatchRatings = (matchId) => {
            const entries = matchRatings[matchId];
            if (!entries) return {};
            const map = {};
            entries.forEach(r => { map[r.player.id] = r; });
            return map;
        };

        // Per-player Elo change over the whole session: the sum of every
        // rated match's (after - before), sorted best first.
        const sessionDeltas = new Map();
        Object.values(matchRatings || {}).forEach(entries => {
            (entries || []).forEach(r => {
                if (r.rating == null || r.rating_before == null) return;
                const cur = sessionDeltas.get(r.player.id)
                    || { name: r.player.name, delta: 0 };
                cur.delta += Number(r.rating) - Number(r.rating_before);
                sessionDeltas.set(r.player.id, cur);
            });
        });
        const deltaRows = [...sessionDeltas.values()].sort((a, b) => b.delta - a.delta);
        const sessionDeltaHtml = deltaRows.length ? `
                <div class="session-elo-deltas">
                    <div class="session-elo-deltas-title">📈 ${session.elo_season ? `${esc(session.elo_season)} Elo` : 'Elo'} this session</div>
                    ${deltaRows.map(p => `<span class="session-elo-delta">${esc(p.name)} ${eloDeltaHtml(p.delta)}</span>`).join('')}
                </div>
            ` : '';

        // Overview tab content
        const overviewHtml = `
                <div id="lineup-block">${this.renderLineupBlock(session)}</div>
                <div id="session-overview-error" class="error hidden"></div>
                <div class="session-meta">
                    <span id="session-started">📅 Started: ${started}
                        <button type="button" class="link-btn admin-only" title="Change start time" aria-label="Change start time"
                            onclick="app.startStartedEdit(${id})">✏️</button></span>
                    <span>⏱️ Duration: ${duration}</span>${avgMatchHtml}
                </div>
                ${sessionDeltaHtml}
                <div class="form-row admin-only" style="align-items: center; margin: 10px 0;">
                    <label style="margin: 0 8px 0 0;">🏆 Tournament:</label>
                    <select id="session-detail-tournament" aria-label="Tournament" onchange="app.setSessionTournament(${id}, this.value)">
                        ${this.tournamentOptions(session.tournament_id)}
                    </select>
                </div>
                <div style="padding: 10px; background: #fff3cd; border-radius: 6px; border: 1px solid #ffeeba; color: #856404;">
                    <strong>💡 Tip:</strong> Click the "Matches" tab above to view individual matches.
                </div>
                <div class="admin-only" style="margin-top: 15px; padding-top: 15px; border-top: 1px solid #eee;">
                    <div id="delete-session-error" class="error hidden" style="margin-bottom: 10px;"></div>
                    <button type="button" class="danger" onclick="app.deleteSession(${id}, ${matchesCount})">🗑️ Delete session</button>
                    ${matchesCount > 0 ? `<span style="color: #666; font-size: 12px; margin-left: 8px;">Also deletes its ${matchesCount} match${matchesCount === 1 ? '' : 'es'} and recalculates Elo.</span>` : ''}
                </div>
            `;

        // Matches tab content
        let matchesHtml = '';
        if (session.matches && session.matches.length > 0) {
            matchesHtml = `<div class="match-list">
                    <div style="margin-bottom: 15px; color: #666; font-size: 14px;">
                        ${session.matches.length} match${session.matches.length !== 1 ? 'es' : ''} in this session
                    </div>
                    ${session.matches.map(m => this.renderMatch(m, getMatchRatings(m.id))).join('')}
                </div>`;
        } else {
            matchesHtml = `
                    <div style="padding: 30px; text-align: center; background: #f8f9fa; border-radius: 6px; color: #666;">
                        <div style="font-size: 48px; margin-bottom: 10px;">♟️</div>
                        <p>No matches recorded yet.</p>
                        <p>Use the form below to add match results.</p>
                    </div>
                `;
        }

        document.getElementById('session-modal-title').textContent = `Session #${id}`;
        document.getElementById('session-modal-content').innerHTML = `
                <div id="overview-content">${overviewHtml}</div>
                <div id="matches-content" class="hidden">${matchesHtml}</div>
            `;

        // Current session (lineup editing, match form) and its matches
        const sameSession = this.currentSession && this.currentSession.id === session.id;
        this.currentSession = session;
        this.showMatchFormAddMode();
        this.loadLineupPrediction(session);
        // Store matches for editing/deleting
        this.currentSessionMatches = session.matches || [];

        // Show match form for all sessions (can add matches to finished sessions)
        // Only show finish button for ongoing sessions
        const finishBtn = document.getElementById('finish-session-btn');
        const matchFormContainer = document.getElementById('match-form-container');
        const finishTooltip = finishBtn.getAttribute('data-tooltip') || 'Session is ongoing - click to finish';

        this.applyFinishState();
        if (session.duration === 'Ongoing') {
            // Session is ongoing - show finish button
            finishBtn.setAttribute('title', finishTooltip);
            finishBtn.setAttribute('aria-label', 'Finish Session - click to set duration');

            // Enable duration input for ongoing sessions
            const durationInput = document.getElementById('finish-duration');
            durationInput.removeAttribute('readonly');
            durationInput.value = '';
        } else {
            // Session is finished - the button is disabled (see applyFinishState)
            finishBtn.setAttribute('title', 'Session is already finished');
            finishBtn.setAttribute('aria-label', 'Finished Session - cannot finish again');

            // Make duration input read-only for finished sessions
            const durationInput = document.getElementById('finish-duration');
            durationInput.setAttribute('readonly', 'true');
            durationInput.value = session.duration || '';
        }

        // Always show match form (can add matches to finished sessions)
        matchFormContainer.classList.remove('hidden');

        // Errors belong to the session they happened in; success messages
        // too, but they survive the reload of the same session.
        this.clearMessage('match-error');
        this.clearMessage('finish-error');
        if (!sameSession) {
            this.clearMessage('match-success');
            this.clearMessage('finish-success');
        }

        // Switch to overview tab by default
        this.switchSessionTab('overview');

        this.openModal('session-modal');
    },

    switchSessionTab(tabName) {
        const overviewTab = document.getElementById('tab-overview');
        const matchesTab = document.getElementById('tab-matches');
        const overviewContent = document.getElementById('overview-content');
        const matchesContent = document.getElementById('matches-content');
        const finishBtn = document.getElementById('finish-session-btn');
        const finishError = document.getElementById('finish-error');
        const finishDurationInput = document.getElementById('finish-duration');

        if (tabName === 'overview') {
            overviewTab.classList.add('active');
            matchesTab.classList.remove('active');
            overviewContent.classList.remove('hidden');
            matchesContent.classList.add('hidden');
            finishBtn.classList.remove('hidden');
            finishDurationInput.classList.remove('hidden');
            // Only show the error box when there is an error to show.
            finishError.classList.toggle('hidden', !finishError.textContent.trim());

            // Restore read-only state based on session status
            // This is set in showSessionDetail and should persist
            if (finishBtn.disabled) {
                finishDurationInput.setAttribute('readonly', 'true');
            } else {
                finishDurationInput.removeAttribute('readonly');
            }
        } else if (tabName === 'matches') {
            overviewTab.classList.remove('active');
            matchesTab.classList.add('active');
            overviewContent.classList.add('hidden');
            matchesContent.classList.remove('hidden');
            finishBtn.classList.add('hidden');
            finishDurationInput.classList.add('hidden');
            finishError.classList.add('hidden');
            document.getElementById('finish-success').classList.add('hidden');
        }
    },

    async addMatch(e) {
        e.preventDefault();

        const modal = document.getElementById('session-modal');
        if (!this.currentSession) return;
        const sessionId = this.currentSession.id;
        const submitBtn = e.target.querySelector('button[type="submit"]');
        if (submitBtn && submitBtn.disabled) return;

        // Clear previous errors (only those inside the session modal)
        this.clearErrors(modal);

        const scoreTeam1 = document.getElementById('match-score-team1').value;
        const scoreTeam2 = document.getElementById('match-score-team2').value;
        const winnerInput = document.getElementById('match-winner').value;

        // Adding: no teams, so the server uses the session's current lineup.
        // Editing: the teams as arranged in the picker.
        const { team1, team2 } = modal.dataset.editingMatchId
            ? this.readTeamPicker('match-teams')
            : { team1: [], team2: [] };

        // Build score object: both scores or neither.
        let score = null;
        if (scoreTeam1 !== '' || scoreTeam2 !== '') {
            if (scoreTeam1 === '' || scoreTeam2 === '') {
                this.showError('match-error', 'Enter both scores, or leave both empty.');
                return;
            }
            score = { team1: parseInt(scoreTeam1, 10), team2: parseInt(scoreTeam2, 10) };
            if (!Number.isInteger(score.team1) || !Number.isInteger(score.team2)) {
                this.showError('match-error', 'Scores must be whole numbers.');
                return;
            }
        }

        // Auto-detect winner if scores are provided and winner not manually set
        // When a team reaches 10 points, they automatically win
        let winner = null;
        if (winnerInput === '' && score) {
            if (score.team1 === 10 && score.team2 < 10) {
                winner = 1;
            } else if (score.team2 === 10 && score.team1 < 10) {
                winner = 2;
            }
        } else if (winnerInput !== '') {
            winner = parseInt(winnerInput);
        }

        // Build payload
        const payload = { team1, team2 };
        if (score) payload.score = score;
        if (winner) payload.winner = winner;

        if (submitBtn) submitBtn.disabled = true;
        try {
            const editingMatchId = modal.dataset.editingMatchId;

            if (editingMatchId) {
                // Editing existing match
                const matchId = parseInt(editingMatchId);
                await api(`/sessions/${sessionId}/matches/${matchId}`, jsonOpts('PUT', payload));
            } else {
                // Creating new match
                await api(`/sessions/${sessionId}/matches`, jsonOpts('POST', payload));
            }

            // Show success
            this.showSuccess('match-success', editingMatchId ? 'Match updated successfully!' : 'Match added successfully!');

            // Clear the form, unless something new was typed while saving.
            const fields = [['match-score-team1', scoreTeam1], ['match-score-team2', scoreTeam2], ['match-winner', winnerInput]]
                .map(([id, sent]) => [document.getElementById(id), sent]);
            if (fields.every(([el, sent]) => el.value === sent)) fields.forEach(([el]) => { el.value = ''; });

            // Sessions and all stats changed with the match.
            await this.refreshAll();

            // Re-render the modal with updated data
            await this.showSessionDetail(sessionId);
        } catch (err) {
            this.showError('match-error', err.message);
        } finally {
            if (submitBtn) {
                submitBtn.disabled = false;
                // In edit mode the picker decides whether Save is allowed.
                if (modal.dataset.editingMatchId) this.refreshPickerButtons('match-teams');
            }
        }
    },

    async finishSession() {
        const modal = document.getElementById('session-modal');
        const finishBtn = document.getElementById('finish-session-btn');
        if (!this.currentSession || finishBtn.disabled) return;
        const sessionId = this.currentSession.id;

        // Check if the open session is already finished before making the API call
        if (this.currentSession.duration !== 'Ongoing') {
            this.showError('finish-error', 'This session is already finished.');
            return;
        }

        // Clear previous errors (only those inside the session modal)
        this.clearErrors(modal);

        const durationInput = document.getElementById('finish-duration');
        const duration = durationInput.value.trim();
        // Duration is optional: if left empty, the server computes
        // now - started_at (floored to whole minutes).

        finishBtn.disabled = true;
        try {
            const res = await api(`/sessions/${sessionId}`, jsonOpts('PATCH', { duration }));
            // Mark it finished locally so the button state is right even if the reload below fails.
            if (this.currentSession && this.currentSession.id === sessionId) {
                this.currentSession.duration = (res && res.duration) || 'Finished';
            }

            this.showSuccess('finish-success', 'Session finished successfully!');

            // The session list and the stats changed with the duration.
            await this.refreshAll();

            // Re-render the open modal in place (no close/reopen).
            await this.showSessionDetail(sessionId);
        } catch (err) {
            this.showError('finish-error', err.message);
        } finally {
            // Back to what the open session allows (finished => disabled).
            this.applyFinishState();
        }
    },

    async deleteMatch(matchId, sessionId) {
        if (!confirm(`Are you sure you want to delete match #${matchId}? This will also delete all related data including player assignments and Elo ratings.`)) {
            return;
        }

        try {
            await api(`/sessions/${sessionId}/matches/${matchId}`, { method: 'DELETE' });

            this.showSuccess('match-success', 'Match deleted successfully!');

            // Sessions and all stats changed with the match.
            await this.refreshAll();

            // Re-render the modal with updated data
            await this.showSessionDetail(sessionId);
        } catch (err) {
            this.showError('match-error', 'Error deleting match: ' + err.message);
        }
    },

    async editMatch(matchId, sessionId) {
        // Find the match in the modal
        const modal = document.getElementById('session-modal');
        const match = this.currentSessionMatches?.find(m => m.id === matchId);
        if (!match) {
            alert('Match not found');
            return;
        }

        // Populate the form with match data
        document.getElementById('match-form-title').textContent = `Edit Match #${matchId}`;
        document.getElementById('match-teams-label').textContent = 'Teams (click a player to move them to the other side)';
        this.renderTeamPicker('match-teams', match.team1, match.team2);

        // Keep whatever score the match has, field by field.
        const existing = match.score || {};
        document.getElementById('match-score-team1').value = existing.team1 ?? '';
        document.getElementById('match-score-team2').value = existing.team2 ?? '';

        // Set winner dropdown
        const winnerSelect = document.getElementById('match-winner');
        winnerSelect.value = match.winner || '';

        // Change the form title to indicate we're editing
        const submitBtn = modal.querySelector('#match-form-container form button[type="submit"]');
        submitBtn.textContent = 'Update Match';

        document.getElementById('match-edit-cancel').classList.remove('hidden');

        // Store the match ID for submission
        modal.dataset.editingMatchId = matchId;
        this.clearMessage('match-error');

        // Scroll to the form
        document.getElementById('match-form-container').classList.remove('hidden');
        document.getElementById('match-form-container').scrollIntoView({ behavior: 'smooth' });
    },



    renderMatch(match, ratingsMap) {
        ratingsMap = ratingsMap || {};
        const ratingOf = (p) => {
            const r = ratingsMap[p.id];
            return (r && r.rating !== undefined && r.rating !== null) ? Number(r.rating) : null;
        };
        const beforeOf = (p) => {
            const r = ratingsMap[p.id];
            return (r && r.rating_before !== undefined && r.rating_before !== null) ? Number(r.rating_before) : null;
        };
        // Show each player's rating as  before -> after (change), so the
        // Elo movement caused by this match is visible at a glance.
        const nameWithRating = (p) => {
            const r = ratingsMap[p.id];
            if (r && r.rating !== undefined && r.rating !== null) {
                const after = Number(r.rating);
                const before = (r.rating_before !== undefined && r.rating_before !== null)
                    ? Number(r.rating_before) : after;
                const delta = after - before;
                return `${esc(p.name)} <span style="color: #888; font-weight: 400; font-size: 12px;">`
                    + `${fixed(before, 2)} → ${fixed(after, 2)} `
                    + eloDeltaHtml(delta, true)
                    + `</span>`;
            }
            return esc(p.name);
        };

        let scoreHtml = '';
        if (match.score && match.score.team1 !== null && match.score.team2 !== null) {
            scoreHtml = `<div style="font-size: 24px; font-weight: bold; color: #333; margin: 10px 0; text-align: center;">
                    <span style="color: #1976d2;">${match.score.team1}</span>
                    <span style="color: #999; margin: 0 15px;">-</span>
                    <span style="color: #d32f2f;">${match.score.team2}</span>
                </div>`;
        }

        let winnerHtml = '';
        if (match.winner) {
            winnerHtml = `<div style="color: #28a745; font-weight: bold; font-size: 14px; margin: 8px 0;">
                    <span style="margin-right: 8px;">🏆</span> Team ${match.winner} wins!
                </div>`;
        } else {
            winnerHtml = '<div style="color: #6c757d; font-size: 14px; margin: 8px 0;">🤝 Draw</div>';
        }

        // Compact ratings summary: team-average Elo (before -> after) + win prob
        const teamAvg = (players) => {
            const afters = [], befores = [];
            players.forEach(p => {
                const a = ratingOf(p), b = beforeOf(p);
                if (a !== null) afters.push(a);
                if (b !== null) befores.push(b);
            });
            if (afters.length === 0) return null;
            const afterAvg = afters.reduce((x, y) => x + y, 0) / afters.length;
            const beforeAvg = befores.length
                ? befores.reduce((x, y) => x + y, 0) / befores.length : null;
            return { afterAvg, beforeAvg };
        };
        const t1 = teamAvg(match.team1);
        const t2 = teamAvg(match.team2);
        let ratingSummary = '';
        if (t1 && t2) {
            // Pre-match win probability comes from the server (same Elo
            // formula as the rating updates); null for unrated matches.
            const winProbHtml = (match.team1_win_prob === null || match.team1_win_prob === undefined) ? ''
                : `<span style="color: #999; margin: 0 8px;">|</span>
                    🎯 Team 1 win: ${fixed(match.team1_win_prob * 100, 1)}%`;
            const teamStr = (t, color, label) => {
                if (t.beforeAvg === null) {
                    return `<span style="color: ${color}; font-weight: 500;">${label} avg: ${fixed(t.afterAvg, 2)}</span>`;
                }
                const d = t.afterAvg - t.beforeAvg;
                return `<span style="color: ${color}; font-weight: 500;">${label} avg: ${fixed(t.beforeAvg, 2)} → ${fixed(t.afterAvg, 2)} `
                    + `${eloDeltaHtml(d, true)}</span>`;
            };
            ratingSummary = `<div style="margin-top: 12px; padding: 8px 12px; background: #f5f5f5; border-radius: 6px; font-size: 13px; color: #555;">
                    ${teamStr(t1, '#1976d2', 'Team 1')}
                    <span style="color: #999; margin: 0 8px;">|</span>
                    ${teamStr(t2, '#d32f2f', 'Team 2')}
                    ${winProbHtml}
                </div>`;
        }

        return `<div class="match-item" style="padding: 16px; border-left: 4px solid #1976d2; border-right: 4px solid #d32f2f;">
                <div style="display: flex; justify-content: space-between; align-items: flex-start; margin-bottom: 12px; gap: 10px;">
                    <div style="flex: 1;">
                        <div style="font-size: 12px; color: #999; margin-bottom: 8px; font-weight: 500;">🟦 Team 1</div>
                        ${match.team1.map(p => `<div style="color: #333; font-size: 14px; margin-bottom: 4px;">${nameWithRating(p)}</div>`).join('')}
                    </div>
                    <div style="flex: 1; text-align: right;">
                        <div style="font-size: 12px; color: #999; margin-bottom: 8px; font-weight: 500;">🟥 Team 2</div>
                        ${match.team2.map(p => `<div style="color: #333; font-size: 14px; margin-bottom: 4px;">${nameWithRating(p)}</div>`).join('')}
                    </div>
                </div>
                
                <div style="border-top: 1px solid #e0e0e0; border-bottom: 1px solid #e0e0e0; padding: 12px 0; margin: 12px 0; text-align: center;">
                    ${winnerHtml}
                    <div style="font-size: 11px; color: #999; margin-top: 4px;">Match #${match.id}</div>
                    <div style="font-size: 11px; color: #999;">entered by ${match.entered_by ? esc(match.entered_by.name) : '—'}</div>
                </div>
                
                ${scoreHtml}
                
                ${this.canModifyMatch(match) ? `<div style="margin-top: 12px; padding-top: 12px; border-top: 1px solid #e0e0e0; display: flex; justify-content: flex-end; gap: 8px;">
                    <button onclick="event.stopPropagation(); app.editMatch(${match.id}, ${match.session_id});" 
                            style="background: #1976d2; color: white; padding: 6px 12px; border: none; border-radius: 4px; cursor: pointer; font-size: 12px;">
                        ✏️ Edit
                    </button>
                    <button onclick="event.stopPropagation(); app.deleteMatch(${match.id}, ${match.session_id});" 
                            style="background: #d32f2f; color: white; padding: 6px 12px; border: none; border-radius: 4px; cursor: pointer; font-size: 12px;">
                        🗑️ Delete
                    </button>
                </div>` : ''}
                
                ${ratingSummary}
            </div>`;
    },

    lineupOf(session) {
        return session.lineup || { team1: session.team1, team2: session.team2 };
    },

    teamNames(players) {
        return players.map(p => esc(p.name)).join(', ');
    },

    renderLineupBlock(session) {
        const lineup = this.lineupOf(session);
        const ids = team => team.map(p => p.id).sort((a, b) => a - b).join(',');
        const changed = ids(lineup.team1) !== ids(session.team1) || ids(lineup.team2) !== ids(session.team2);
        const startedAs = changed
            ? `<div style="margin-top: 8px; font-size: 12px; color: #888;">Started as: ${this.teamNames(session.team1)} vs ${this.teamNames(session.team2)}</div>`
            : '';
        return `
                <div style="margin: 15px 0; padding: 15px; background: #f8f9fa; border-radius: 6px; border: 1px solid #e0e0e0;">
                    <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px;">
                        <strong>Current lineup</strong>
                        <button type="button" class="needs-key" onclick="app.startLineupEdit()">Change teams</button>
                    </div>
                    <div style="display: flex; justify-content: space-between; align-items: center; gap: 10px;">
                        <div style="flex: 1; text-align: center;">
                            <div style="font-size: 12px; color: #888;">Team 1</div>
                            <div style="font-weight: 500;">${this.teamNames(lineup.team1)}</div>
                            <div id="lineup-prob-1" style="font-size: 28px; font-weight: bold;"></div>
                        </div>
                        <div style="font-size: 14px; color: #999;">vs</div>
                        <div style="flex: 1; text-align: center;">
                            <div style="font-size: 12px; color: #888;">Team 2</div>
                            <div style="font-weight: 500;">${this.teamNames(lineup.team2)}</div>
                            <div id="lineup-prob-2" style="font-size: 28px; font-weight: bold;"></div>
                        </div>
                    </div>
                    ${startedAs}
                </div>`;
    },

    // Win prediction for the current lineup, from the server's Elo.
    async loadLineupPrediction(session) {
        const lineup = this.lineupOf(session);
        const current = this.startRequest('prediction');
        try {
            const pred = await api('/elo/predict', jsonOpts('POST',
                { team1: lineup.team1.map(p => p.id), team2: lineup.team2.map(p => p.id), session_id: session.id }));
            // Ignore a superseded request or one for a session that is no longer open.
            if (!current() || !this.currentSession || this.currentSession.id !== session.id) return;
            const p1 = Math.round(pred.team1_win_prob * 100);
            const el1 = document.getElementById('lineup-prob-1');
            const el2 = document.getElementById('lineup-prob-2');
            if (!el1 || !el2) return;
            if (!Number.isFinite(p1)) {
                el1.textContent = el2.textContent = '\u2013';
                el1.style.color = el2.style.color = '';
                return;
            }
            el1.textContent = `${p1}%`;
            el2.textContent = `${100 - p1}%`;
            el1.style.color = p1 >= 50 ? '#2e7d32' : '#c62828';
            el2.style.color = p1 >= 50 ? '#c62828' : '#2e7d32';
        } catch (err) {
            console.error('Failed to load prediction:', err);
        }
    },

    startLineupEdit() {
        const lineup = this.lineupOf(this.currentSession);
        document.getElementById('lineup-block').innerHTML = `
                <div style="margin: 15px 0; padding: 15px; background: #f8f9fa; border-radius: 6px; border: 1px solid #e0e0e0;">
                    <div style="margin-bottom: 10px;"><strong>Change teams</strong> <span style="font-size: 12px; color: #888;">— click a player to move them to the other side</span></div>
                    <div id="lineup-error" class="error hidden" style="margin-bottom: 10px;"></div>
                    <div id="lineup-picker"></div>
                    <div style="margin-top: 10px; display: flex; gap: 8px;">
                        <button type="button" class="primary" data-picker-save="lineup-picker" onclick="app.saveLineup()">Save</button>
                        <button type="button" onclick="app.cancelLineupEdit()">Cancel</button>
                    </div>
                </div>`;
        this.renderTeamPicker('lineup-picker', lineup.team1, lineup.team2);
    },

    cancelLineupEdit() {
        document.getElementById('lineup-block').innerHTML = this.renderLineupBlock(this.currentSession);
        this.loadLineupPrediction(this.currentSession);
    },

    async saveLineup() {
        const teams = this.readTeamPicker('lineup-picker');
        if (teams.team1.length === 0 || teams.team2.length === 0) return;
        const saveBtn = document.querySelector('[data-picker-save="lineup-picker"]');
        if (saveBtn && saveBtn.disabled) return;
        const id = this.currentSession.id;
        if (saveBtn) saveBtn.disabled = true;
        try {
            await api(`/sessions/${id}/lineup`, jsonOpts('PUT', teams));
            await this.loadSessions();
            await this.showSessionDetail(id);
        } catch (err) {
            this.showError('lineup-error', err.message);
        } finally {
            // The picker may have been re-rendered; re-enable only if still valid.
            if (saveBtn) saveBtn.disabled = false;
            this.refreshPickerButtons('lineup-picker');
        }
    },

    // Match form in "add" mode: teams come from the current lineup.
    showMatchFormAddMode() {
        const modal = document.getElementById('session-modal');
        delete modal.dataset.editingMatchId;
        const lineup = this.lineupOf(this.currentSession);
        document.getElementById('match-form-title').textContent = 'Add Match';
        document.getElementById('match-teams-label').textContent = 'Teams (current lineup — change it in the Overview tab)';
        document.getElementById('match-teams').innerHTML =
            `<div style="padding: 8px 0;">${this.teamNames(lineup.team1)} <span style="color: #999;">vs</span> ${this.teamNames(lineup.team2)}</div>`;
        const submitBtn = modal.querySelector('#match-form-container form button[type="submit"]');
        if (submitBtn) {
            submitBtn.textContent = 'Add Match';
            submitBtn.disabled = false;
        }
        document.getElementById('match-edit-cancel').classList.add('hidden');
    },

    // Leave edit mode without saving: empty the fields edit mode filled in.
    cancelMatchEdit() {
        ['match-score-team1', 'match-score-team2', 'match-winner'].forEach(id => { document.getElementById(id).value = ''; });
        this.clearMessage('match-error');
        this.showMatchFormAddMode();
    },

    // Two-column team editor: click a chip to move it to the other team.
    // State lives in this.pickers[containerId]; read it with readTeamPicker.
    renderTeamPicker(containerId, team1Players, team2Players) {
        this.pickers = this.pickers || {};
        this.pickers[containerId] = {
            team1: team1Players.map(p => p.name),
            team2: team2Players.map(p => p.name)
        };
        this.drawTeamPicker(containerId);
    },

    drawTeamPicker(containerId) {
        const state = this.pickers[containerId];
        const col = (team, cls, label) => `
                <div class="team-picker-col ${cls}">
                    <div style="font-size: 12px; color: #666; margin-bottom: 6px;">${label}</div>
                    ${state[team].map((name, i) =>
                    `<button type="button" class="player-chip" title="Move to the other team" data-picker-move="${containerId}" data-team="${team}" data-index="${i}">${esc(name)}</button>`
                ).join('') || '<span style="font-size: 12px; color: #c62828;">needs at least one player</span>'}
                </div>`;
        const el = document.getElementById(containerId);
        if (!el) return;
        el.innerHTML = `<div class="team-picker">${col('team1', 't1', 'Team 1')}${col('team2', 't2', 'Team 2')}</div>`;
        this.refreshPickerButtons(containerId);
    },

    // Enable the picker's save button(s) only while both teams have a player.
    refreshPickerButtons(containerId) {
        const state = this.pickers && this.pickers[containerId];
        if (!state) return;
        const valid = state.team1.length > 0 && state.team2.length > 0;
        document.querySelectorAll(`[data-picker-save="${containerId}"]`).forEach(btn => { btn.disabled = !valid; });
    },

    movePickerPlayer(containerId, from, index) {
        const state = this.pickers[containerId];
        const to = from === 'team1' ? 'team2' : 'team1';
        state[to].push(...state[from].splice(index, 1));
        this.drawTeamPicker(containerId);
        // The pressed chip was re-created in the other column; keep keyboard focus on it.
        const moved = document.querySelectorAll(`[data-picker-move="${containerId}"][data-team="${to}"]`);
        if (moved.length) moved[moved.length - 1].focus();
    },

    readTeamPicker(containerId) {
        const state = this.pickers[containerId];
        return { team1: [...state.team1], team2: [...state.team2] };
    },

    // Inline editor for the session start time (admin only).
    startStartedEdit(sessionId) {
        const s = this.currentSession;
        if (!s || s.id !== sessionId) return;
        const value = s.started_at.slice(0, 19).replace(' ', 'T');
        document.getElementById('session-started').innerHTML = `📅 Started:
                <input type="datetime-local" step="1" id="session-started-input" value="${esc(value)}" style="width: auto;">
                <button type="button" class="primary" onclick="app.saveStartedAt(${sessionId})">Save</button>
                <button type="button" class="secondary" onclick="app.showSessionDetail(${sessionId})">Cancel</button>`;
    },

    async saveStartedAt(sessionId) {
        const v = document.getElementById('session-started-input').value;
        if (!v) return;
        const startedAt = v.replace('T', ' ') + (v.length === 16 ? ':00' : '');
        try {
            await api(`/sessions/${sessionId}/started_at`, jsonOpts('PUT', { started_at: startedAt }));
            await Promise.all([this.showSessionDetail(sessionId), this.refreshAll()]);
        } catch (err) {
            this.showError('session-overview-error', err.message);
        }
    },

    async deleteSession(sessionId, matchCount) {
        if (matchCount > 0) {
            // Deleting played matches rewrites everyone's Elo: make it deliberate.
            const typed = prompt(`Session #${sessionId} has ${matchCount} match${matchCount === 1 ? '' : 'es'}. `
                + `Deleting it deletes them too, and Elo and stats are recalculated. This cannot be undone.\n\n`
                + `Type the session number (${sessionId}) to confirm:`);
            if (typed === null) return;
            if (typed.trim() !== String(sessionId)) {
                this.showError('delete-session-error', 'Session number did not match; nothing was deleted.');
                return;
            }
        } else if (!confirm(`Delete session #${sessionId}? It has no matches, so no stats or Elo change. This cannot be undone.`)) {
            return;
        }
        document.getElementById('delete-session-error')?.classList.add('hidden');
        try {
            await api(`/sessions/${sessionId}${matchCount > 0 ? '?with_matches=true' : ''}`, { method: 'DELETE' });
            this.closeSessionModal();
            await this.refreshAll();
        } catch (err) {
            this.showError('delete-session-error', err.message);
        }
    },

    async setSessionTournament(sessionId, tournamentId) {
        try {
            await api(`/sessions/${sessionId}/tournament`,
                jsonOpts('PUT', { tournament_id: tournamentId ? parseInt(tournamentId) : null }));
        } catch (err) {
            alert(err.message);
        }
        await Promise.all([this.showSessionDetail(sessionId), this.loadSessions()]);
    },
});
