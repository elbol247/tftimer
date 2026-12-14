// Player detail modal: Elo chart, head-to-head, position, admin actions.
Object.assign(app, {
    async showPlayerDetail(playerId, e) {
        if (e) {
            e.preventDefault();
        }

        const current = this.startRequest('player');
        this.clearMessage('player-error');
        try {
            const [data, h2h] = await Promise.all([
                api(`/players/${playerId}`),
                api(`/players/${playerId}/head-to-head`).catch(err => ({ error: err.message })),
            ]);
            if (!current()) return;
            this.renderPlayerDetail(data);
            this.renderHeadToHead(h2h);
            this.openModal('player-modal');
        } catch (err) {
            if (!current()) return;
            console.error('Failed to load player details:', err);
            // Show the failure in the player modal itself.
            document.getElementById('player-modal-title').textContent = 'Player Details';
            document.getElementById('player-stats-summary').innerHTML = '';
            document.getElementById('player-match-list').innerHTML = '';
            document.getElementById('player-elo-chart').innerHTML = '';
            document.getElementById('player-h2h').innerHTML = '';
            document.getElementById('player-admin').innerHTML = '';
            document.getElementById('player-position').innerHTML = '';
            this.showError('player-error', 'Failed to load player details: ' + err.message);
            this.openModal('player-modal');
        }
    },

    renderPlayerDetail(data) {
        // Update modal title
        document.getElementById('player-modal-title').textContent = data.player.name;

        // Render player stats summary
        const currentEloHtml = data.current_elo !== null && data.current_elo !== undefined
            ? `<strong>Current Elo:</strong> ${fixed(data.current_elo, 2)}`
            : '<strong>Current Elo:</strong> N/A (no matches)';

        const statsSummary = `
                <div class="tile-grid">
                    ${tileHtml(data.total_sessions, 'Sessions', 'lg blue')}
                    ${tileHtml(data.total_matches, 'Matches', 'lg green')}
                    ${tileHtml(`${data.win_pct}%`, 'Win Rate', 'lg orange')}
                </div>
                <div class="tile-grid">
                    ${tileHtml(`${data.wins}W`, 'Wins', 'purple')}
                    ${tileHtml(`${data.losses}L`, 'Losses', 'red')}
                    ${tileHtml(`${data.draws}D`, 'Draws', 'grey')}
                </div>
                <div style="margin-top: 10px; padding-top: 10px; border-top: 1px solid #ddd; font-size: 14px;">
                    ${currentEloHtml}
                </div>
            `;

        document.getElementById('player-stats-summary').innerHTML = statsSummary;
        document.getElementById('player-position').innerHTML = this.renderPlayerPosition(data.player, data.position);
        document.getElementById('player-admin').innerHTML = this.renderPlayerAdmin(data.player);
        this.renderEloChart(document.getElementById('player-elo-chart'), data.matches || []);

        // Render match history
        let matchesHtml = '';
        if (data.matches && data.matches.length > 0) {
            matchesHtml = data.matches.map(m => this.renderPlayerMatch(m)).join('');
        } else {
            matchesHtml = `
                    <div style="padding: 30px; text-align: center; background: #f8f9fa; border-radius: 6px; color: #666;">
                        <p>No match history available.</p>
                    </div>
                `;
        }

        document.getElementById('player-match-list').innerHTML = matchesHtml;
    },

    // Elo after every rated match, oldest first, as an SVG line with a
    // crosshair tooltip. The match history below is the table view.
    renderEloChart(container, matches) {
        // Elo is computed in match-id order, so plot in that order.
        const pts = matches.filter(m => m.rating_after != null && m.rating_before != null)
            .slice().sort((a, b) => a.match_id - b.match_id);
        if (pts.length < 2) { container.innerHTML = ''; return; }
        const W = 640, H = 220, L = 44, R = 56, T = 12, B = 28;
        const vals = pts.map(m => m.rating_after).concat([pts[0].rating_before]);
        let lo = Math.min(...vals), hi = Math.max(...vals);
        const pad = Math.max(5, (hi - lo) * 0.1);
        lo -= pad; hi += pad;
        // Round gridline steps: 5, 10, 20, 25, 50, 100...
        const raw = (hi - lo) / 4;
        const mag = Math.pow(10, Math.floor(Math.log10(raw)));
        const step = [1, 2, 2.5, 5, 10].map(f => f * mag).find(s => s >= raw);
        lo = Math.floor(lo / step) * step; hi = Math.ceil(hi / step) * step;
        // Point 0 is the rating before the first match; point i is after match i.
        const series = [pts[0].rating_before, ...pts.map(m => m.rating_after)];
        const x = i => L + (W - L - R) * i / (series.length - 1);
        const y = v => T + (H - T - B) * (hi - v) / (hi - lo);
        const grid = [];
        for (let v = lo; v <= hi + 1e-9; v += step) {
            grid.push(`<line x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}" stroke="#e6e6e6" stroke-width="1"/>
                    <text x="${L - 6}" y="${y(v) + 4}" text-anchor="end" font-size="11" fill="#666">${Math.round(v)}</text>`);
        }
        // A few date labels along the bottom (first, last, and in between).
        const n = series.length - 1;
        const ticks = [...new Set([1, Math.round(n / 3), Math.round(2 * n / 3), n])].filter(i => i >= 1);
        const dateLabels = ticks.map(i => `<text x="${x(i)}" y="${H - 8}" text-anchor="middle" font-size="11" fill="#666">${esc(pts[i - 1].date)}</text>`);
        const path = series.map((v, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)},${y(v).toFixed(1)}`).join('');
        const last = series[n];
        container.innerHTML = `
                <h3 style="margin: 0 0 8px;">Elo over time</h3>
                <div style="position: relative;">
                    <svg viewBox="0 0 ${W} ${H}" width="100%" role="img" aria-label="Elo rating after each match, from ${fixed(series[0], 0)} to ${fixed(last, 0)} over ${n} matches" style="display: block; touch-action: pan-y;">
                        ${grid.join('')}
                        ${dateLabels.join('')}
                        <path d="${path}" fill="none" stroke="#1976d2" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>
                        <circle cx="${x(n)}" cy="${y(last)}" r="4" fill="#1976d2" stroke="#fff" stroke-width="2"/>
                        <text x="${x(n) + 8}" y="${y(last) + 4}" font-size="12" font-weight="600" fill="#333">${fixed(last, 0)}</text>
                        <g class="elo-hover" visibility="hidden">
                            <line class="elo-cross" y1="${T}" y2="${H - B}" stroke="#999" stroke-width="1"/>
                            <circle class="elo-dot" r="4" fill="#1976d2" stroke="#fff" stroke-width="2"/>
                        </g>
                        <rect class="elo-hit" x="${L}" y="${T}" width="${W - L - R}" height="${H - T - B}" fill="transparent"/>
                    </svg>
                    <div class="elo-tip" style="position: absolute; pointer-events: none; display: none; background: #fff; border: 1px solid #ddd; border-radius: 4px; padding: 6px 8px; font-size: 12px; box-shadow: 0 2px 6px rgba(0,0,0,0.12); white-space: nowrap;"></div>
                </div>`;
        const svg = container.querySelector('svg');
        const hover = svg.querySelector('.elo-hover');
        const tip = container.querySelector('.elo-tip');
        const hide = () => { hover.setAttribute('visibility', 'hidden'); tip.style.display = 'none'; };
        const show = evt => {
            const box = svg.getBoundingClientRect();
            const sx = (evt.clientX - box.left) * W / box.width;
            const i = Math.max(1, Math.min(n, Math.round((sx - L) / (W - L - R) * n)));
            const m = pts[i - 1];
            hover.setAttribute('visibility', 'visible');
            hover.querySelector('.elo-cross').setAttribute('x1', x(i));
            hover.querySelector('.elo-cross').setAttribute('x2', x(i));
            hover.querySelector('.elo-dot').setAttribute('cx', x(i));
            hover.querySelector('.elo-dot').setAttribute('cy', y(series[i]));
            const delta = m.rating_after - m.rating_before;
            const result = m.winner == null ? 'Draw' : (m.winner === m.team ? 'Win' : 'Loss');
            const score = m.score_for != null && m.score_against != null ? ` ${m.score_for}–${m.score_against}` : '';
            tip.replaceChildren();
            [`${m.date} · Match #${m.match_id}`,
             `${result}${score} vs ${m.opponent_team_name}`,
             `Elo ${fixed(m.rating_after, 1)} (${delta >= 0 ? '+' : ''}${fixed(delta, 1)})`].forEach((t, k) => {
                const d = document.createElement('div');
                d.textContent = t;
                if (k === 2) d.style.fontWeight = '600';
                tip.appendChild(d);
            });
            tip.style.display = 'block';
            const px = x(i) * box.width / W;
            const left = px + 12 + tip.offsetWidth > box.width ? px - 12 - tip.offsetWidth : px + 12;
            tip.style.left = `${Math.max(0, left)}px`;
            tip.style.top = `${Math.max(0, y(series[i]) * box.height / H - tip.offsetHeight - 8)}px`;
        };
        const hit = svg.querySelector('.elo-hit');
        hit.addEventListener('pointermove', show);
        hit.addEventListener('pointerdown', show);
        hit.addEventListener('pointerleave', hide);
    },

    // Record with and against every player who shared a match.
    renderHeadToHead(rows) {
        const el = document.getElementById('player-h2h');
        if (rows && rows.error) {
            el.innerHTML = `<p style="color: #dc3545;">Failed to load head-to-head: ${esc(rows.error)}</p>`;
            return;
        }
        if (!rows || rows.length === 0) { el.innerHTML = ''; return; }
        const rec = r => {
            if (!r.matches) return '<span style="color: #bbb;">–</span>';
            const decided = r.wins + r.losses;
            const pct = decided ? Math.round(100 * r.wins / decided) + '%' : '–';
            return `${r.wins}–${r.losses}${r.draws ? `–${r.draws}` : ''} <span style="color: #888;">(${pct})</span>`;
        };
        el.innerHTML = `
                <h3 style="margin: 0 0 8px;">Head-to-head</h3>
                <div style="overflow-x: auto;">
                <table>
                    <thead><tr><th>Player</th><th title="Same team: wins–losses(–draws)">Together</th><th title="Opposite teams: wins–losses(–draws)">Against</th></tr></thead>
                    <tbody>${rows.map(r => `<tr>
                        <td><button type="button" class="link-btn" data-player-id="${r.player.id}">${esc(r.player.name)}</button></td>
                        <td>${rec(r.with)}</td>
                        <td>${rec(r.against)}</td>
                    </tr>`).join('')}</tbody>
                </table>
                </div>
                <div style="font-size: 12px; color: #888; margin-top: 4px;">Wins–losses(–draws); % of decided matches.</div>`;
    },

    POSITION_LABELS: {
        attack: 'Attacker', defence: 'Defender', both: 'Both',
        both_attack: 'Both, prefers attack', both_defence: 'Both, prefers defence',
    },

    // Preferred position; editable by admins and by the key's own player.
    renderPlayerPosition(player, position) {
        const label = this.POSITION_LABELS[position] || 'Not set';
        const canEdit = this.me && (this.me.role === 'admin' || this.me.player_id === player.id);
        const select = canEdit ? `
                <select id="player-position-select" aria-label="Preferred position" onchange="app.setPlayerPosition(${player.id}, this.value)" style="max-width: 200px; margin-left: 8px;">
                    <option value=""${position ? '' : ' selected'}>Not set</option>
                    ${Object.entries(this.POSITION_LABELS).map(([v, l]) =>
                    `<option value="${v}"${v === position ? ' selected' : ''}>${esc(l)}</option>`).join('')}
                </select>` : '';
        return `<div style="margin: 0 0 12px; font-size: 14px;"><strong>Position:</strong> ${esc(label)}${select}</div>`;
    },

    async setPlayerPosition(playerId, value) {
        this.clearMessage('player-error');
        try {
            await api(`/players/${playerId}/position`, jsonOpts('PUT', { position: value || null }));
            await this.showPlayerDetail(playerId);
        } catch (err) {
            this.showError('player-error', err.message);
        }
    },

    // Admin-only rename / merge box in the player modal.
    renderPlayerAdmin(player) {
        const others = (this.players || []).filter(p => p.id !== player.id)
            .slice().sort((a, b) => a.name.localeCompare(b.name));
        return `
                <div style="padding: 15px; border: 1px solid #e0e0e0; border-radius: 6px;">
                    <strong>Admin</strong>
                    <form class="form-row" style="align-items: center; margin-top: 10px;" onsubmit="app.renamePlayer(event, ${player.id})">
                        <label for="player-rename-input" style="margin: 0 8px 0 0;">Rename to</label>
                        <input type="text" id="player-rename-input" value="${esc(player.name)}" maxlength="50" style="max-width: 200px;">
                        <button type="submit" class="secondary">Rename</button>
                    </form>
                    <form class="form-row" style="align-items: center; margin-top: 10px;" onsubmit="app.mergePlayer(event, ${player.id})">
                        <label for="player-merge-select" style="margin: 0 8px 0 0;">Merge into</label>
                        <select id="player-merge-select" style="max-width: 200px;">
                            <option value="">Choose player…</option>
                            ${others.map(p => `<option value="${p.id}">${esc(p.name)}</option>`).join('')}
                        </select>
                        <button type="submit" class="danger">Merge</button>
                    </form>
                    <div style="font-size: 12px; color: #888; margin-top: 6px;">
                        Merge moves all of ${esc(player.name)}'s matches and sessions to the chosen player, deletes ${esc(player.name)} and recalculates Elo.
                    </div>
                </div>`;
    },

    async renamePlayer(e, playerId) {
        e.preventDefault();
        const name = document.getElementById('player-rename-input').value.trim();
        if (!name) return;
        this.clearMessage('player-error');
        try {
            await api(`/players/${playerId}`, jsonOpts('PATCH', { name }));
            await this.refreshAll();
            await this.showPlayerDetail(playerId);
        } catch (err) {
            this.showError('player-error', err.message);
        }
    },

    async mergePlayer(e, playerId) {
        e.preventDefault();
        const into = parseInt(document.getElementById('player-merge-select').value);
        if (!into) return;
        const from = (this.players || []).find(p => p.id === playerId);
        const target = (this.players || []).find(p => p.id === into);
        if (!confirm(`Merge "${from ? from.name : playerId}" into "${target ? target.name : into}"? `
            + `All matches and sessions move over, "${from ? from.name : playerId}" is deleted and Elo is recalculated. This cannot be undone.`)) return;
        this.clearMessage('player-error');
        try {
            await api(`/players/${playerId}/merge`, jsonOpts('POST', { into }));
            await this.refreshAll();
            await this.showPlayerDetail(into);
        } catch (err) {
            this.showError('player-error', err.message);
        }
    },

    renderPlayerMatch(m) {
        const date = new Date(m.date + 'T00:00:00').toLocaleDateString();
        const teamColor = m.team === 1 ? '#1976d2' : '#d32f2f';

        // The current player is always first in current_player_first (guaranteed by backend)
        // Format: "current_player, teammate1, teammate2"
        const currentPlayerFirst = esc(m.current_player_first);
        const opponentTeamName = esc(m.opponent_team_name);

        let resultHtml = '';
        if (m.winner !== null && m.winner !== undefined) {
            const isWin = (m.team === 1 && m.winner === 1) || (m.team === 2 && m.winner === 2);
            resultHtml = `<div style="color: ${isWin ? '#2e7d32' : '#c62828'}; font-weight: bold; font-size: 14px;">
                    ${isWin ? '🏆 Win' : '💔 Loss'}
                </div>`;
        } else {
            resultHtml = '<div style="color: #6c757d; font-size: 14px;">🤝 Draw</div>';
        }

        let scoreHtml = '';
        if (m.score_for !== null && m.score_for !== undefined && m.score_against !== null && m.score_against !== undefined) {
            scoreHtml = `<div style="font-size: 20px; font-weight: bold; color: #333; margin: 8px 0; text-align: center;">
                    <span style="color: ${teamColor};">${m.score_for}</span>
                    <span style="color: #999; margin: 0 10px;">-</span>
                    <span style="color: ${teamColor === '#1976d2' ? '#d32f2f' : '#1976d2'};">${m.score_against}</span>
                </div>`;
        }

        let ratingHtml = '';
        if (m.rating_before !== null && m.rating_before !== undefined && m.rating_after !== null && m.rating_after !== undefined) {
            const delta = m.rating_after - m.rating_before;
            ratingHtml = `<div style="font-size: 12px; color: #666; text-align: center; margin-top: 8px;">
                    <span style="color: #888;">Rating:</span> ${fixed(m.rating_before, 2)} → ${fixed(m.rating_after, 2)}
                    ${eloDeltaHtml(delta, true)}
                </div>`;
        }

        // Win probability
        const winProb = m.win_probability;
        const winProbHtml = winProb !== undefined && winProb !== null
            ? `<div style="font-size: 12px; color: #666; text-align: center; margin-top: 8px;">
                    <span style="color: #888;">Predicted win chance:</span> 
                    <span style="color: #1976d2; font-weight: 600;">${fixed(winProb, 1)}%</span>
                </div>`
            : '';

        return `<div class="match-item" style="padding: 12px; border-left: 4px solid ${teamColor};">
                <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px;">
                    <div>
                        <span style="color: ${teamColor}; font-size: 13px; font-weight: 600;">${currentPlayerFirst}</span>
                        <span style="color: #999; margin: 0 10px;">vs</span>
                        <span style="color: ${teamColor === '#1976d2' ? '#d32f2f' : '#1976d2'}; font-size: 13px; font-weight: 600;">${opponentTeamName}</span>
                    </div>
                    <div style="font-size: 11px; color: #999;">Session #${m.session_id} • Match #${m.match_id}</div>
                </div>
                <div style="color: #666; font-size: 12px; margin-bottom: 8px;">📅 ${esc(date)}</div>
                ${resultHtml}
                ${scoreHtml}
                ${ratingHtml}
                ${winProbHtml}
            </div>`;
    },
});
