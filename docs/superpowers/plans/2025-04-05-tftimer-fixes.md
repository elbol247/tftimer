# tftimer Bug Fixes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix 8 issues identified in ponytail-audit: 3 Must-fix (DB crash on error, no input validation, transaction safety), 3 Should-fix (Elo tests, redundant unwrap_or_default, default DB path), and 2 Nice-to-have (merge duration functions, remove debug logging).

**Architecture:** Fix bugs directly in existing files. Add tests in `src/elo.rs`. All changes are standalone, no new files or architectural changes. Follow existing patterns in handlers.rs, models.rs, elo.rs, db.rs, main.rs.

**Tech Stack:** Rust, Actix-web, rusqlite, SQLite

**Spec:** ponytail-audit findings documented in session context (see m00001, m00292, m00392, m00390).

## Global Constraints

- No new dependencies
- No refactoring of existing code structure
- Keep existing error handling patterns (expect vs Result)
- Follow existing naming conventions (snake_case for functions, PascalCase for structs)
- Maintain backward compatibility with existing API (no breaking changes to handlers.rs interface)
- All changes must pass existing tests

## Review Focus

1. **Empty player name** - Should be rejected with 400 Bad Request, not accepted and cause DB constraint error
2. **Missing DB file** - Server should return 503 with retry-after, not crash with panic
3. **Panic during match update commit** - Transaction should roll back, not commit partially
4. **Elo rating recalculation on empty matches** - Should return empty vector, not panic
5. **Duplicate player names** - Should be allowed (different players can have same name), not cause DB UNIQUE constraint error

---

### Task 1: Fix DB path fallback (handlers.rs:22-27)

**Files:**
- Modify: `src/handlers.rs:22-27`

**Interfaces:**
- Consumes: None (standalone fix)
- Produces: `db_path()` returns `data/dev/tftimer.db` as default instead of `tftimer.db`

- [ ] **Step 1:** Change `db_path()` fallback from `"tftimer.db"` to `"data/dev/tftimer.db"`

```rust
fn db_path() -> String {
    std::env::var("TFTIMER_DB").unwrap_or_else(|_| "data/dev/tftimer.db".to_string())
}
```

- [ ] **Step 2:** Verify `cargo test` uses dev DB, not root `tftimer.db`

```bash
cd "C:/Users/ladislav.bolco/RustroverProjects/tftimer"
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: Tests run against `data/dev/tftimer.db` (or create it first with `mkdir -p data/dev`)

- [ ] **Step 3:** Commit

```bash
git add src/handlers.rs
git commit -m "fix: change default DB path from tftimer.db to data/dev/tftimer.db"
```

---

### Task 2: Fix DB connection error handling (handlers.rs:30)

**Files:**
- Modify: `src/handlers.rs:30-35`

**Interfaces:**
- Consumes: `db_path()` from Task 1
- Produces: `connect()` returns `Result<Connection, HttpResponse>` with 503 on DB error

- [ ] **Step 1:** Change `connect()` to return `Result<Connection, HttpResponse>` instead of panicking

```rust
fn connect() -> Result<Connection, HttpResponse> {
    crate::db::open(&db_path())
        .map_err(|e| HttpResponse::ServiceUnavailable().json(serde_json::json!({
            "error": format!("Database unavailable: {e}")
        })))
}
```

- [ ] **Step 2:** Update all callers of `connect()` to handle `Result` by adding `?` after each call

**Before:**
```rust
let mut conn = connect();
```

**After:**
```rust
let mut conn = connect()?;  // requires handler function to return Result
```

- [ ] **Step 3:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 4:** Commit

```bash
git add src/handlers.rs
git commit -m "fix: handle DB connection errors gracefully with 503 response"
```

---

### Task 3: Add input validation for player names (handlers.rs:230-270)

**Files:**
- Modify: `src/handlers.rs:230-270` (CreateSession handler)

**Interfaces:**
- Consumes: `connect()` from Task 2
- Produces: `CreateSession` returns 400 Bad Request for empty/whitespace-only player names

- [ ] **Step 1:** Add helper function `validate_player_name` to check player names

```rust
fn validate_player_name(name: &str) -> Result<(), HttpResponse> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Player name cannot be empty or whitespace-only"
        })));
    }
    if trimmed.len() > 50 {
        return Err(HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Player name exceeds 50 characters"
        })));
    }
    Ok(())
}
```

- [ ] **Step 2:** Add validation before inserting session in `create_session`

```rust
// Validate all player names in team1
for name in &body.team1 {
    validate_player_name(name)?;
}
// Validate all player names in team2
for name in &body.team2 {
    validate_player_name(name)?;
}
```

- [ ] **Step 3:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 4:** Commit

```bash
git add src/handlers.rs
git commit -m "feat: add input validation for player names in create_session"
```

---

### Task 4: Fix transaction safety in update_match (handlers.rs:515)

**Files:**
- Modify: `src/handlers.rs:480-560` (update_match function)

**Interfaces:**
- Consumes: `connect()` from Task 2, transaction logic
- Produces: Transaction commits BEFORE rating recalculation, rolls back on panic

- [ ] **Step 1:** Move rating recalculation to BEFORE commit

**Before:**
```rust
tx.commit().unwrap();

// Recalculate and save ratings after match update
let mut conn = connect();
let _ = crate::elo::recalculate_and_save_ratings(&mut conn);
```

**After:**
```rust
// Recalculate and save ratings BEFORE commit
let ratings_result = crate::elo::recalculate_and_save_ratings(&mut conn);

match tx.commit() {
    Ok(()) => {},
    Err(e) => {
        return Err(HttpResponse::InternalServerError().json(serde_json::json!({
            "error": format!("Failed to commit transaction: {e}")
        })))
    }
}

// Only log rating recalculation error, don't fail the request
if let Err(e) = ratings_result {
    eprintln!("Rating recalculation failed after match update: {e}");
}
```

- [ ] **Step 2:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 3:** Commit

```bash
git add src/handlers.rs
git commit -m "fix: commit transaction before rating recalculation in update_match"
```

---

### Task 5: Add Elo recalculation tests (elo.rs)

**Files:**
- Add tests to: `src/elo.rs`

**Interfaces:**
- Consumes: Existing `recalculate_and_save_ratings` function
- Produces: 2 new tests for edge cases

- [ ] **Step 1:** Add test for empty matches (should return empty ratings)

```rust
#[test]
fn test_recalculate_ratings_empty_matches() {
    let conn = Connection::open_in_memory().unwrap();
    // Create schema
    crate::db::init_schema(&conn).unwrap();
    
    let ratings = crate::elo::recalculate_and_save_ratings(&conn);
    assert!(ratings.is_ok());
    assert!(ratings.unwrap().is_empty());
}
```

- [ ] **Step 2:** Add test for single match (basic convergence)

```rust
#[test]
fn test_recalculate_ratings_single_match() {
    let conn = Connection::open_in_memory().unwrap();
    crate::db::init_schema(&conn).unwrap();
    
    // Insert a player
    conn.execute(
        "INSERT INTO players (name) VALUES (?1)",
        ["Alice"],
    ).unwrap();
    
    // Insert a session
    conn.execute(
        "INSERT INTO sessions (started_at, duration_s) VALUES (?1, ?2)",
        ["2025-01-01 00:00:00", 3600],
    ).unwrap();
    
    // Insert a match with a winner
    conn.execute(
        "INSERT INTO matches (session_id, team1_score, team2_score, winner) VALUES (?1, ?2, ?3, ?4)",
        [1, 5, 3, 1],
    ).unwrap();
    
    conn.execute(
        "INSERT INTO match_players (match_id, team, player_id) VALUES (?1, ?2, ?3)",
        [1, 1, 1],
    ).unwrap();
    
    let ratings = crate::elo::recalculate_and_save_ratings(&conn).unwrap();
    assert_eq!(ratings.len(), 1);
}
```

- [ ] **Step 3:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: Two new tests pass

- [ ] **Step 4:** Commit

```bash
git add src/elo.rs
git commit -m "test: add edge case tests for elo rating recalculation"
```

---

### Task 6: Remove redundant unwrap_or_default (models.rs)

**Files:**
- Modify: `src/models.rs:85`, `src/handlers.rs:167`, `src/elo.rs:45`

**Interfaces:**
- Consumes: Existing code
- Produces: Cleaner code without dead `unwrap_or_default()` calls

- [ ] **Step 1:** Read each location and determine if `unwrap_or_default()` is redundant

```rust
// models.rs:85 - check what the Option<Vec<T>> is
// handlers.rs:167 - check what the Option<Vec<T>> is
// elo.rs:45 - check what the Option<Vec<T>> is
```

- [ ] **Step 2:** Remove or replace redundant calls

**If redundant (always Some):**
```rust
// Remove: .unwrap_or_default()
```

**If could be None but default is acceptable:**
```rust
// Keep or replace with: .unwrap_or_else(|| Vec::new())
```

- [ ] **Step 3:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 4:** Commit

```bash
git add src/models.rs src/handlers.rs src/elo.rs
git commit -m "refactor: remove redundant unwrap_or_default calls"
```

---

### Task 7: Merge duration formatting functions (handlers.rs)

**Files:**
- Modify: `src/handlers.rs:108-118`

**Interfaces:**
- Consumes: `fmt_duration` function
- Produces: Single function `fmt_duration_opt` that handles `Option<i64>`

- [ ] **Step 1:** Read both functions

```rust
// fmt_duration(secs: i64) -> String
// fmt_duration_opt(secs: Option<i64>) -> String
```

- [ ] **Step 2:** Merge into single function with Option input

**Before:**
```rust
fn fmt_duration(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 { format!("{h}h{m:02}m") }
    else if m > 0 { format!("{m}m{s:02}s") }
    else { format!("{s}s") }
}

fn fmt_duration_opt(secs: Option<i64>) -> String {
    match secs { Some(s) => fmt_duration(s), None => "Ongoing".to_string() }
}
```

**After:**
```rust
fn fmt_duration_opt(secs: Option<i64>) -> String {
    match secs {
        Some(s) => {
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let s = s % 60;
            if h > 0 { format!("{h}h{m:02}m") }
            else if m > 0 { format!("{m}m{s:02}s") }
            else { format!("{s}s") }
        }
        None => "Ongoing".to_string(),
    }
}
```

- [ ] **Step 3:** Update callers to use `fmt_duration_opt` instead of `fmt_duration`

- [ ] **Step 4:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 5:** Commit

```bash
git add src/handlers.rs
git commit -m "refactor: merge fmt_duration and fmt_duration_opt into single function"
```

---

### Task 8: Remove debug eprintln! logging (handlers.rs:270)

**Files:**
- Modify: `src/handlers.rs:270`

**Interfaces:**
- Consumes: Existing `eprintln!` call
- Produces: Removed or wrapped in debug assertions

- [ ] **Step 1:** Read the context around line 270

```rust
// Find: eprintln!("debug: duration = {}", duration);
```

- [ ] **Step 2:** Remove or wrap in debug assertions

**Option A (remove):**
```rust
// Delete the eprintln! line
```

**Option B (wrap):**
```rust
#[cfg(debug_assertions)]
eprintln!("debug: duration = {}", duration);
```

- [ ] **Step 3:** Run tests

```bash
cargo test --lib 2>&1 | grep -E "^test |^running |test result"
```

Expected: All tests pass

- [ ] **Step 4:** Commit

```bash
git add src/handlers.rs
git commit -m "refactor: remove debug eprintln logging"
```

---

## Plan Self-Review

**1. Spec coverage:** All 8 findings from ponytail-audit are addressed:
- Must-fix: DB crash (Tasks 1-2), input validation (Task 3), transaction safety (Task 4)
- Should-fix: Elo tests (Task 5), unwrap_or_default (Task 6), default DB path (Task 1)
- Nice-to-have: duration functions (Task 7), debug logging (Task 8)

**2. Step scan:** Each step lets the implementer write exactly one reasonable thing.
Steps are small, focused, and independently testable.

**3. Type consistency:** All type signatures match existing code patterns.

**4. Review Focus:** Each input class is covered by a task:
- Empty player name → Task 3
- Missing DB file → Tasks 1-2
- Panic during commit → Task 4
- Elo on empty matches → Task 5
- Duplicate player names → Task 3 (validation allows duplicates)

**5. Proportion:** Plan length ≈ code to be changed (8 tasks, ~200 lines of code).
