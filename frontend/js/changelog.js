// Release notes ("What's new", opened from the version in the header) and the
// "new version is live" banner.

// The changelog's inline Markdown: `code` and **bold**; everything escaped.
function changelogInline(text) {
    return esc(text)
        .replace(/`([^`]+)`/g, '<code>$1</code>')
        .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
}

Object.assign(app, {
    UPDATE_CHECK_MS: 5 * 60 * 1000,

    async showChangelog() {
        this.clearMessage('changelog-error');
        const body = document.getElementById('changelog-body');
        body.innerHTML = '<p class="teams-muted">Loading…</p>';
        this.openModal('changelog-modal');
        try {
            const { releases } = await api('/changelog');
            body.innerHTML = this.renderChangelog(releases);
        } catch (err) {
            body.innerHTML = '';
            this.showError('changelog-error', 'Failed to load the release notes: ' + err.message);
        }
    },

    closeChangelog() {
        this.closeModal('changelog-modal');
    },

    renderChangelog(releases) {
        if (!releases.length) return '<p class="teams-muted">No release notes.</p>';
        return releases.map(r => `
            <div class="cl-release">
                <h3>v${esc(r.version)}${r.date ? `<span class="cl-date">${esc(formatReleaseDate(r.date))}</span>` : ''}${r.version === this.version ? '<span class="cl-current">running</span>' : ''}</h3>
                ${r.notes.map(n => `<p>${changelogInline(n)}</p>`).join('')}
                ${r.sections.map(s => `
                    <h4>${esc(s.title)}</h4>
                    <ul>${s.items.map(i => `<li>${changelogInline(i)}</li>`).join('')}</ul>`).join('')}
            </div>`).join('');
    },

    // An open tab keeps running the scripts it was loaded with. When the
    // server reports another version, offer a reload (never forced: a score
    // may be being typed). Checked when the page becomes visible again and
    // every few minutes while it is.
    async checkForUpdate() {
        if (!this.version || document.hidden) return;
        let latest;
        try {
            ({ version: latest } = await api('/version'));
        } catch (_) {
            return;  // offline or restarting: the next check tries again
        }
        if (!latest || latest === this.version) return;
        document.getElementById('update-banner-text').textContent =
            `tftimer was updated to v${latest}. Reload to use the new version.`;
        document.getElementById('update-banner').classList.remove('hidden');
    },

    reloadForUpdate() {
        // Typed event scores are sent first (pagehide flushes them too).
        if (this.evFlush) this.evFlush();
        location.reload();
    },
});

document.getElementById('changelog-modal').addEventListener('close', () => {
    if ('changelog-modal' in app._openers) app.closeChangelog();
});
document.addEventListener('visibilitychange', () => {
    if (!document.hidden) app.checkForUpdate();
});
setInterval(() => app.checkForUpdate(), app.UPDATE_CHECK_MS);
