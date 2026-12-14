// Statistics view: player, team, daily and global stats.
Object.assign(app, {
    switchStatsTab(tabName) {
        const playerTab = document.getElementById('stats-tab-player');
        const teamTab = document.getElementById('stats-tab-team');
        const playerContent = document.getElementById('stats-player-content');
        const teamContent = document.getElementById('stats-team-content');

        if (tabName === 'player') {
            playerTab.classList.add('active');
            teamTab.classList.remove('active');
            playerContent.classList.remove('hidden');
            teamContent.classList.add('hidden');
            // Clear the team player filter, and reload the team table so it
            // does not keep showing the old filter rows.
            const filter = document.getElementById('team-player-filter');
            if (filter.value) {
                filter.value = '';
                this.loadTeamStats();
            }
        } else {
            playerTab.classList.remove('active');
            teamTab.classList.add('active');
            playerContent.classList.add('hidden');
            teamContent.classList.remove('hidden');
        }
    },

    async loadStats() {
        const range = document.getElementById('stats-range').value;
        const sort = document.getElementById('stats-sort').value;

        const url = statsUrl('/stats', {
            competition: document.getElementById('stats-competition').value,
            range,
            by: sort
        });

        const current = this.startRequest('stats');
        try {
            const data = await api(url);
            if (!current()) return;
            this.renderStats(data);
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load stats:', err);
            this.showError('stats-error', err.message);
        }
    },

    renderStats(data) {
        document.getElementById('stats-error').classList.add('hidden');

        let html = this.competitionBanner(data);
        if (data.range) {
            html += `<p style="color: #666; margin-bottom: 15px;">Showing: ${esc(data.range)}</p>`;
        }

        if (data.players.length === 0) {
            html += '<p>No stats available for the selected criteria.</p>';
        } else {
            html += `
                    <div class="table-scroll"><table class="player-stats-table">
                        <thead>
                            <tr>
                                <th>Player</th>
                                <th>Sessions</th>
                                <th>Play Time</th>
                                <th>Matches</th>
                                <th>Wins</th>
                                <th>Losses</th>
                                <th>Draws</th>
                                <th>Win %</th>
                                <th>Elo Rating</th>
                                <th>Goals For</th>
                                <th>Goals Against</th>
                                <th>Goal Ratio</th>
                            </tr>
                        </thead>
                        <tbody>
                            ${data.players.map(p => this.renderPlayerStat(p)).join('')}
                        </tbody>
                    </table></div>
                `;
        }

        document.getElementById('stats-content').innerHTML = html;
    },

    // Goals for / goals against. The API sends null when nothing was
    // conceded: "∞" if goals were scored, "-" if there were no goals at all.
    goalRatioCell(ratio, scoreFor) {
        if (ratio === null || ratio === undefined) {
            return `<td style="font-weight: 500;${scoreFor > 0 ? ' color: #28a745;' : ''}">${scoreFor > 0 ? '∞' : '-'}</td>`;
        }
        const color = ratio > 1 ? ' color: #28a745;' : ratio < 1 ? ' color: #dc3545;' : '';
        return `<td style="font-weight: 500;${color}">${ratio.toFixed(2)}</td>`;
    },

    renderPlayerStat(p) {
        return `<tr>
                <td style="font-weight: 500;"><button type="button" class="link-btn" data-player-id="${p.player.id}">${esc(p.player.name)}</button></td>
                <td>${p.sessions}</td>
                <td>${esc(p.play_time)}</td>
                <td>${p.matches}</td>
                <td style="color: #28a745;">${p.wins}</td>
                <td style="color: #dc3545;">${p.losses}</td>
                <td>${p.draws}</td>
                <td>${p.win_pct}%</td>
                <td style="font-weight: 600; color: #666;">${p.elo_rating !== null && p.elo_rating !== undefined ? fixed(p.elo_rating, 2) : '-'}</td>
                <td style="color: #28a745; font-weight: 600;">${p.score_for}</td>
                <td style="color: #dc3545; font-weight: 600;">${p.score_against}</td>
                ${this.goalRatioCell(p.score_ratio, p.score_for)}
            </tr>`;
    },

    async loadTeamStats() {
        const range = document.getElementById('team-stats-range').value;
        const sortBy = document.getElementById('team-sort-by').value;
        const minMatches = parseInt(document.getElementById('team-min-matches').value) || 0;
        const teamPlayer = document.getElementById('team-player-filter').value;

        const url = statsUrl('/stats/teams', {
            competition: document.getElementById('team-stats-competition').value,
            range,
            by: sortBy,
            min_matches: minMatches > 0 ? minMatches : '',
            team_player: teamPlayer
        });

        const current = this.startRequest('team-stats');
        try {
            const data = await api(url);
            if (!current()) return;
            this.renderTeamStats(data);
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load team stats:', err);
            this.showError('team-stats-error', err.message);
        }
    },

    renderTeamStats(data) {
        document.getElementById('team-stats-error').classList.add('hidden');

        let html = '';
        html += this.competitionBanner(data);
        if (data.range) {
            html += `<p style="color: #666; margin-bottom: 15px;">Showing: ${esc(data.range)}</p>`;
        }

        if (data.teams.length === 0) {
            html += '<p>No team stats available for the selected criteria.</p>';
        } else {
            html += `
                    <div class="table-scroll"><table class="player-stats-table">
                        <thead>
                            <tr>
                                <th>Team</th>
                                <th>Matches</th>
                                <th>Wins</th>
                                <th>Losses</th>
                                <th>Draws</th>
                                <th>Win %</th>
                                <th>Elo</th>
                                <th>Score For</th>
                                <th>Score Against</th>
                                <th>Goal Ratio</th>
                            </tr>
                        </thead>
                        <tbody>
                            ${data.teams.map(t => this.renderTeamStat(t)).join('')}
                        </tbody>
                    </table></div>
                `;
        }

        document.getElementById('team-stats-content').innerHTML = html;
    },

    renderTeamStat(t) {
        const winPct = t.win_pct === '-' ? '-' : t.win_pct + '%';
        return `<tr>
                <td style="font-weight: 500;">${esc(t.team_name)}</td>
                <td>${t.matches}</td>
                <td style="color: #28a745;">${t.wins}</td>
                <td style="color: #dc3545;">${t.losses}</td>
                <td>${t.draws}</td>
                <td>${winPct}</td>
                <td style="font-weight: 600; color: #1e70bf;">${fixed(t.elo_rating, 2)}</td>
                <td>${t.total_score_for}</td>
                <td>${t.total_score_against}</td>
                ${this.goalRatioCell(t.score_ratio, t.total_score_for)}
            </tr>`;
    },

    async loadDailySummary() {
        this.clearMessage('daily-error');

        const date = document.getElementById('daily-date').value || localDate();

        const current = this.startRequest('daily');
        try {
            const data = await api(`/daily?date=${encodeURIComponent(date)}`);
            if (!current()) return;
            this.renderDailySummary(data);
            this.showSuccess('daily-success', `Loaded daily summary for ${date}`);
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load daily summary:', err);
            this.showError('daily-error', err.message);
        }
    },

    renderDailySummary(data) {
        const html = `
                <div class="tile-grid wide">
                    ${tileHtml(data.session_count, 'Sessions', 'lg daily')}
                    ${tileHtml(data.match_count, 'Matches', 'lg daily')}
                    ${tileHtml(this.formatDuration(data.total_duration_s), 'Total Duration', 'lg daily')}
                </div>

                <h3 style="margin-top: 20px;">Player Statistics</h3>
                ${this.renderPlayerStats(data.player_stats)}
                
                <h3 style="margin-top: 20px;">Team Statistics</h3>
                ${this.renderDailyTeamStats(data.team_stats)}
            `;

        document.getElementById('daily-stats-content').innerHTML = html;
    },

    renderPlayerStats(playerStats) {
        const players = Object.entries(playerStats).map(([id, stats]) => ({
            id: parseInt(id),
            ...stats
        }));

        if (players.length === 0) {
            return '<p style="color: #666;">No matches played on this day.</p>';
        }

        const sorted = [...players].sort((a, b) => b.matches - a.matches);

        return `
                <div class="table-scroll">
                    <table style="width: 100%; border-collapse: collapse;">
                        <thead>
                            <tr style="background: #f8f9fa;">
                                <th style="padding: 10px; text-align: left; border-bottom: 2px solid #e0e0e0;">Player</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Sessions</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Matches</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Wins</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Losses</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Draws</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Time</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Elo Δ</th>
                            </tr>
                        </thead>
                        <tbody>
                            ${sorted.map(p => this.renderDailyPlayer(p)).join('')}
                        </tbody>
                    </table>
                </div>
            `;
    },

    renderDailyPlayer(p) {
        return `<tr>
                <td style="padding: 10px; font-weight: 500;">${esc(p.player.name)}</td>
                <td style="padding: 10px; text-align: center;">${p.sessions}</td>
                <td style="padding: 10px; text-align: center;">${p.matches}</td>
                <td style="padding: 10px; text-align: center; color: #28a745;">${p.wins}</td>
                <td style="padding: 10px; text-align: center; color: #dc3545;">${p.losses}</td>
                <td style="padding: 10px; text-align: center;">${p.draws}</td>
                <td style="padding: 10px; text-align: center;">${this.formatDuration(p.time_s)}</td>
                <td style="padding: 10px; text-align: center;">${eloDeltaHtml(p.elo_delta)}</td>
            </tr>`;
    },

    renderDailyTeamStats(teamStats) {
        const teams = Object.entries(teamStats).map(([key, stats]) => ({
            key,
            ...stats
        }));

        if (teams.length === 0) {
            return '<p style="color: #666;">No matches played on this day.</p>';
        }

        const sorted = [...teams].sort((a, b) => b.matches - a.matches);

        return `
                <div class="table-scroll">
                    <table style="width: 100%; border-collapse: collapse;">
                        <thead>
                            <tr style="background: #f8f9fa;">
                                <th style="padding: 10px; text-align: left; border-bottom: 2px solid #e0e0e0;">Team</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Matches</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Wins</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Losses</th>
                                <th style="padding: 10px; text-align: center; border-bottom: 2px solid #e0e0e0;">Draws</th>
                            </tr>
                        </thead>
                        <tbody>
                            ${sorted.map(t => this.renderDailyTeam(t)).join('')}
                        </tbody>
                    </table>
                </div>
            `;
    },

    renderDailyTeam(t) {
        return `<tr>
                <td style="padding: 10px; font-weight: 500;">${esc(t.key)}</td>
                <td style="padding: 10px; text-align: center;">${t.matches}</td>
                <td style="padding: 10px; text-align: center; color: #28a745;">${t.wins}</td>
                <td style="padding: 10px; text-align: center; color: #dc3545;">${t.losses}</td>
                <td style="padding: 10px; text-align: center;">${t.draws}</td>
            </tr>`;
    },

    formatDuration(seconds) {
        if (!seconds || seconds <= 0) return '0m';
        const h = Math.floor(seconds / 3600);
        const m = Math.floor((seconds % 3600) / 60);
        if (h > 0) return `${h}h ${m}m`;
        return `${m}m`;
    },

    async loadGlobalStats() {
        this.clearMessage('global-error');

        const range = document.getElementById('global-range').value;

        const url = statsUrl('/stats/global', {
            competition: document.getElementById('global-competition').value,
            range
        });

        const current = this.startRequest('global-stats');
        try {
            const data = await api(url);
            if (!current()) return;
            this.renderGlobalStats(data);
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load global stats:', err);
            this.showError('global-error', err.message);
        }
    },

    async recalculateEloRatings() {
        if (!confirm('This will recalculate all Elo ratings from match history. This operation cannot be undone. Continue?')) {
            return;
        }

        try {
            await api('/elo/recalculate', { method: 'POST' });

            alert('Elo ratings recalculated successfully!');

            // Refresh stats and, if the session modal is open, its ratings.
            const modal = document.getElementById('session-modal');
            const open = !modal.classList.contains('hidden') && this.currentSession;
            await Promise.all([
                this.loadGlobalStats(),
                this.loadStats(),
                this.loadTeamStats(),
                open ? this.showSessionDetail(this.currentSession.id) : null
            ]);
        } catch (err) {
            alert('Error recalculating ratings: ' + err.message);
        }
    },

    renderGlobalStats(data) {
        document.getElementById('global-error').classList.add('hidden');

        let rangeHtml = '';
        if (data.range) {
            rangeHtml = `<p style="color: #666; margin-bottom: 15px;">Showing: ${esc(data.range)}</p>`;
        }
        rangeHtml = this.competitionBanner(data) + rangeHtml;

        document.getElementById('global-stats-content').innerHTML = `
                ${rangeHtml}
                <div class="stats-grid">
                    <div class="stat-box">
                        <div class="stat-value">${data.sessions}</div>
                        <div class="stat-label">Sessions</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${data.matches}</div>
                        <div class="stat-label">Matches</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${data.players}</div>
                        <div class="stat-label">Players</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${esc(data.total_play_time)}</div>
                        <div class="stat-label">Total Play Time</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${esc(data.avg_session_time)}</div>
                        <div class="stat-label">Avg Session</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${esc(data.avg_match_time)}</div>
                        <div class="stat-label">Avg Match</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-value">${esc(data.longest_session_time)}</div>
                        <div class="stat-label">Longest Session</div>
                    </div>
                </div>
            `;
    },

    // ------------------------------------------------ current lineup
});
