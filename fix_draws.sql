-- Find match_players records for player_id = 8 that don't have a matching match
SELECT mp.*
FROM match_players mp
LEFT JOIN matches m ON mp.match_id = m.id
WHERE mp.player_id = 8 AND m.id IS NULL;

-- Or find match_players records that point to draws (winner IS NULL)
SELECT mp.*, m.*
FROM match_players mp
JOIN matches m ON mp.match_id = m.id
WHERE mp.player_id = 8 AND m.winner IS NULL;

-- Delete orphaned match_players records (be careful!)
DELETE FROM match_players
WHERE match_id NOT IN (SELECT id FROM matches);
