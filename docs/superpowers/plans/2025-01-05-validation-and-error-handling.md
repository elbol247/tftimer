# Validation and Error Handling Fixes

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add missing player name validation to `create_match` and fix rating recalculation error handling in `create_match` and `delete_match` to match the behavior in `update_match`.

**Architecture:** The changes are localized to the match handler functions in `src/handlers.rs`. Validation logic already exists in `validate_player_name()` and can be reused. Error handling for rating recalculation will be updated to return HTTP 500 instead of silently ignoring failures.

**Tech Stack:** Rust, Actix-web, Rusqlite

**Spec:** This plan addresses the findings from the ponytail review of uncommitted changes in `src/handlers.rs`.

## Global Constraints

- Player name validation: non-empty, <= 50 chars after trimming (existing `validate_player_name()` function at `src/handlers.rs:32`)
- Rating recalculation failures should return HTTP 500 with error message (consistent with `update_match` behavior)
- All tests must pass after changes
- No new dependencies allowed

## Review Focus

1. **Empty or too-long player names in match creation** — Currently allowed, should be rejected with HTTP 400 like in `update_match`
2. **Silent rating failures after match creation/deletion** — Ratings become stale without user notification; should return HTTP 500
3. **Inconsistent error handling between match operations** — `update_match` returns errors but `create_match`/`delete_match` do not

---

### Task 1: Add player name validation to `create_match`

**Files:**
- Modify: `src/handlers.rs:647-685` (create_match function)

**Interfaces:**
- Consumes: `validate_player_name()` from `src/handlers.rs:32`
- Produces: HTTP 400 response for invalid player names in match creation

- [ ] **Step 1: Write the failing test**

Add a test to `src/handlers.rs` that verifies `create_match` rejects empty names and names >50 chars:

```rust
#[actix_web::test]
async fn test_create_match_invalid_player_names() {
    // Test empty name
    let body = web::Json(CreateMatch {
        team1: vec!["".to_string()],
        team2: vec!["Bob".to_string()],
        score: Some(Score { team1: Some(5), team2: Some(3) }),
        winner: Some(1),
    });
    let response = create_match(web::Path(1i64), body).await;
    // Assert HTTP 400 response

    // Test name too long (>50 chars)
    let long_name = "a".repeat(51);
    let body = web::Json(CreateMatch {
        team1: vec![long_name],
        team2: vec!["Bob".to_string()],
        score: Some(Score { team1: Some(5), team2: Some(3) }),
        winner: Some(1),
    });
    let response = create_match(web::Path(1i64), body).await;
    // Assert HTTP 400 response
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test test_create_match_invalid_player_names -p tftimer --lib`
Expected: FAIL with "function not defined" or "no such test"

- [ ] **Step 3: Implement validation in `create_match`**

Add player name validation loop before the transaction (similar to `update_match` lines 767-785):

```rust
// Validate player names in the request
for name in &body.team1 {
    if let Err(_) = validate_player_name(name) {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": format!("Invalid team 1 name '{name}'")
        }));
    }
}
for name in &body.team2 {
    if let Err(_) = validate_player_name(name) {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": format!("Invalid team 2 name '{name}'")
        }));
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test test_create_match_invalid_player_names -p tftimer --lib`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/handlers.rs
git commit -m "feat: add player name validation to create_match"
```

---

### Task 2: Fix rating recalculation error handling in `create_match`

**Files:**
- Modify: `src/handlers.rs:666` (create_match function)

**Interfaces:**
- Consumes: `recalculate_and_save_ratings()` from `src/elo.rs:22`
- Produces: HTTP 500 response when rating recalculation fails (instead of silently ignoring)

- [ ] **Step 1: Update error handling in `create_match`**

Change line 666 from:
```rust
let _ = crate::elo::recalculate_and_save_ratings(&mut conn);
```

To:
```rust
if let Err(e) = crate::elo::recalculate_and_save_ratings(&mut conn) {
    return HttpResponse::InternalServerError().json(serde_json::json!({
        "error": format!("Rating recalculation failed: {e}")
    }))
}
```

- [ ] **Step 2: Run tests to verify behavior**

Run: `cargo test create_match -p tftimer --lib`
Expected: Tests pass, rating recalculation errors now return HTTP 500

- [ ] **Step 3: Commit**

```bash
git add src/handlers.rs
git commit -m "fix: return error on rating recalculation failure in create_match"
```

---

### Task 3: Fix rating recalculation error handling in `delete_match`

**Files:**
- Modify: `src/handlers.rs:707` (delete_match function)

**Interfaces:**
- Consumes: `recalculate_and_save_ratings()` from `src/elo.rs:22`
- Produces: HTTP 500 response when rating recalculation fails (instead of silently ignoring)

- [ ] **Step 1: Update error handling in `delete_match`**

Change line 707 from:
```rust
let _ = crate::elo::recalculate_and_save_ratings(&mut conn);
```

To:
```rust
if let Err(e) = crate::elo::recalculate_and_save_ratings(&mut conn) {
    return HttpResponse::InternalServerError().json(serde_json::json!({
        "error": format!("Rating recalculation failed: {e}")
    }))
}
```

- [ ] **Step 2: Run tests to verify behavior**

Run: `cargo test delete_match -p tftimer --lib`
Expected: Tests pass, rating recalculation errors now return HTTP 500

- [ ] **Step 3: Commit**

```bash
git add src/handlers.rs
git commit -m "fix: return error on rating recalculation failure in delete_match"
```

---

### Task 4: Run all tests and verify consistency

**Files:**
- No code changes

- [ ] **Step 1: Run all tests**

Run: `cargo test -p tftimer --lib`
Expected: All 6 tests pass (including the 2 new tests for validation)

- [ ] **Step 2: Manual verification**

Start dev server and test:
1. Create match with empty player name → expect HTTP 400
2. Create match with >50 char name → expect HTTP 400
3. Update a match's players with invalid name → expect HTTP 400 (existing behavior)
4. Create a match that causes rating recalculation to fail (if possible) → expect HTTP 500

- [ ] **Step 3: Final commit**

```bash
git add src/handlers.rs
git commit -m "test: add validation tests and fix rating error handling"
```
