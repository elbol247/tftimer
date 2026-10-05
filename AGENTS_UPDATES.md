# AGENTS.md - Updates Summary

## What Changed

Updated AGENTS.md to include explicit pre-action checks to prevent affecting the stable instance without permission.

## Key Sections Added

### 1. Pre-Action Checklist Table

Created a comprehensive checklist in table format covering:
- **Build/Rebuild Commands**: Clearly marks `cargo build --release` as requiring permission
- **Server Operations**: Explicitly states user must stop/restart stable server
- **Database Operations**: States stable DB is off-limits (not even to read)
- **File Operations**: Marks `data/stable/` modifications as requiring permission

### 2. How to Ask for Permission

Added clear template for requesting permission:

```
> I need to build the release version for this change to take effect.
> 
> Should I proceed with `cargo build --release`?
> 
> (This will affect the stable instance when it restarts)
```

### 3. Common Scenarios

Added 3 realistic scenarios showing:
1. Code change needing release build
2. Dev server restart
3. Need to inspect stable DB (with alternative approach)

### 4. Important Rules Summary

TL;DR section with 5 clear rules:
1. NEVER stop or restart stable
2. NEVER touch the stable DB
3. NEVER build release without permission
4. DEV is yours to play with
5. When in doubt, ask

### 5. Updated Common tasks

Changed "Build frozen binary" to say **Requires explicit permission - ask first**

### 6. Updated Do NOT section

Enhanced with more specific rules:
- **Stop or restart the stable server** - User must do this
- **Build `target/release/tftimer` without explicit permission** - This affects the running stable instance
- **Read, modify, or touch `data/stable/tftimer.db` in any way** - The stable DB is off-limits
- **Modify `data/stable/` files without explicit permission** - These are frozen copies

### 7. Updated Database rules

Changed from "Never touch it manually" to **"Never read, modify, or touch in any way"** - more explicit.

## Rules Implemented (Per User Request)

✅ `cargo build` is safe to do (creates dev binary)
✅ Only `cargo build --release` needs explicit permission
✅ Never restart or stop stable (user must do it)
✅ You can stop and restart dev as you please
✅ Never read or modify stable db
✅ Do whatever you want with dev db

## Testing

- All existing tests pass (4/4)
- AGENTS.md syntax is valid markdown
- No functional code changes (only documentation)
