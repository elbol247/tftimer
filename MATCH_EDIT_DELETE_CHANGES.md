# Match Editing and Deletion Implementation

## Summary
Implemented full functionality to edit and delete matches from the UI, with proper database cleanup of all related data.

## Backend Changes

### 1. `src/models.rs` - Added new functions:

- **`delete_match(conn, match_id)`** - Deletes a match and all related data:
  - Deletes from `match_ratings` table (foreign key dependency)
  - Deletes from `match_players` table (foreign key dependency)
  - Deletes from `matches` table
  - Returns count of affected rows

- **`update_match(conn, match_id, team1_score, team2_score, winner)`** - Updates match scores and winner:
  - Updates the `matches` table with new scores and winner
  - Returns count of updated rows

- **`replace_match_players(conn, match_id, team, player_names)`** - Replaces players in a match team:
  - Deletes existing players for the specified team
  - Inserts new players from the provided list
  - Uses `get_or_create_player` to handle new players

- Made `players_in_match` public (changed from `fn` to `pub fn`) so handlers can use it

### 2. `src/handlers.rs` - Added new HTTP endpoints:

- **`delete_match(session_id, match_id)`** - DELETE endpoint:
  - Verifies session and match exist
  - Calls `models::delete_match()`
  - Recalculates Elo ratings after deletion
  - Returns success message with count of deleted records

- **`update_match(session_id, match_id, body)`** - PUT endpoint:
  - Accepts `UpdateMatch` struct with optional team1, team2, score, winner
  - Updates match data using `models::update_match()`
  - Replaces team players using `models::replace_match_players()` if teams provided
  - Recalculates Elo ratings after update
  - Returns updated match data

- **`UpdateMatch` struct** - Request body for match updates:
  - `team1: Vec<String>` - Optional new team 1 players
  - `team2: Vec<String>` - Optional new team 2 players
  - `score: Option<MatchScore>` - Optional new scores
  - `winner: Option<i64>` - Optional new winner

- Updated `ApiDoc` to include new endpoints in OpenAPI spec

### 3. `src/main.rs` - Added routes:

```rust
.route("/sessions/{session_id}/matches/{match_id}", web::delete().to(handlers::delete_match))
.route("/sessions/{session_id}/matches/{match_id}", web::put().to(handlers::update_match))
```

## Frontend Changes

### 1. `frontend.html`:

- Added `currentSessionMatches` property to store matches for current modal session

- Added **deleteMatch(matchId, sessionId)** function:
  - Shows confirmation dialog
  - Calls DELETE endpoint
  - Reloads sessions and stats after deletion

- Added **editMatch(matchId, sessionId)** function:
  - Finds match in stored matches
  - Populates match form with match data
  - Changes submit button to "Update Match"
  - Sets `editingMatchId` data attribute on modal

- Modified **addMatch()** to handle both creating and updating:
  - Checks for `editingMatchId` data attribute
  - Uses PUT method if editing, POST if creating
  - Shows appropriate success message
  - Resets form after successful operation

- Modified **renderMatch(match, ratingsMap)**:
  - Added Edit button (blue) with pencil icon
  - Added Delete button (red) with trash icon
  - Both buttons have `event.stopPropagation()` to prevent modal close

- Modified **showSessionDetail(id)**:
  - Stores matches in `this.currentSessionMatches` for editing

## Database Tables Affected

When a match is deleted, these tables are cleaned up in order:
1. `match_ratings` - Elo ratings for the match
2. `match_players` - Player assignments to the match
3. `matches` - The match record itself

When a match is updated:
- `matches` table is updated with new scores/winner
- `match_players` table is replaced if new teams are provided
- `match_ratings` are recalculated via Elo system

## API Endpoints

### DELETE /sessions/{session_id}/matches/{match_id}
Delete a match and all related data.

### PUT /sessions/{session_id}/matches/{match_id}
Update a match with new data.

**Request body:**
```json
{
  "team1": ["Alice", "Bob"],
  "team2": ["Charlie", "David"],
  "score": {
    "team1": 10,
    "team2": 8
  },
  "winner": 1
}
```

All fields are optional - only provided fields will be updated.

## UI Flow

1. User opens session modal
2. Each match shows Edit and Delete buttons
3. Click Edit:
   - Form populates with match data
   - Button changes to "Update Match"
   - User modifies and submits
4. Click Delete:
   - Confirmation dialog appears
   - Match and all related data deleted
   - UI refreshes automatically

## Testing Checklist

- [ ] Create a new match
- [ ] Edit the match (change players, scores, winner)
- [ ] Verify Elo ratings update after edit
- [ ] Delete the match
- [ ] Verify all related data is removed from DB
- [ ] Verify stats recalculate correctly after delete
- [ ] Test with multiple players per team
- [ ] Test with partial updates (e.g., only change scores, not teams)

## Notes

- Elo ratings are automatically recalculated after any match change
- Match deletion is permanent (but database backups are taken on every DB open)
- Team players are fully replaced when updating - no partial updates
- Empty team arrays in update mean "keep existing teams"
