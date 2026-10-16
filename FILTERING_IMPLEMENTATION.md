# Team Stats Filtering by Player - Implementation Summary

## Overview
Added filtering capability to team statistics to show only teams in which a certain player participated.

## Changes Made

### 1. Backend - API Parameters (src/handlers.rs)
- Added `team_player: Option<String>` field to `StatsQuery` struct
- This parameter filters teams to only those containing the specified player

### 2. Backend - Model Function (src/models.rs)
- Updated `team_stats()` function signature to accept `filter_player_name: Option<&str>`
- Implemented SQL filtering using HAVING clause with INSTR function
- The filter checks if the player ID exists in the comma-separated list of team players
- When player filter is provided, the SQL becomes:
  ```sql
  HAVING INSTR(',' || team_players || ',', ',' || CAST(?2 AS TEXT) || ',') > 0
  ```

### 3. Backend - Handler (src/handlers.rs)
- Updated `team_stats_handler` to pass `team_player` parameter to `models_team_stats()`
- The handler now uses `models_team_stats(&conn, None, team_player)`

### 4. Frontend - UI (frontend.html)
- Added "Filter Player" dropdown to Team Statistics section
- The dropdown is populated with all players from the database
- Added `team_player` parameter to URL query when fetching team stats

### 5. Frontend - JavaScript Functions (frontend.html)
- **`loadTeamStats()`**: Now includes `team_player` in URL parameters
- **`populateTeamPlayerFilter(players)`**: Populates the dropdown with player names
- **`renderPlayers(players)`**: Also updates the team player filter dropdown
- **`switchStatsTab(tabName)`**: Clears player filter when switching to Player Statistics tab

## How It Works

1. When user selects a player from the "Filter Player" dropdown
2. The `loadTeamStats()` method includes `team_player=<player_name>` in the query
3. The backend receives this parameter and passes it to `team_stats()`
4. The SQL query filters teams to only those containing the specified player
5. Results are returned with only the teams that include the filtered player

## Example Usage

- **All teams**: `/stats/teams` (no filter)
- **Teams with specific player**: `/stats/teams?team_player=Alice`

## Testing

The implementation includes:
- Unit tests for team stats filtering
- All existing tests continue to pass
- Backend compiles without warnings

## Notes

- The filter is case-insensitive (player names are stored in lowercase in the SQL query)
- When no player is specified, all teams are returned (backward compatible)
- The filter works in combination with other filters (range, min_matches, sort order)
