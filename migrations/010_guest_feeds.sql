-- Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

-- Stable token for a guest's OBS feed, separate from their join link.
ALTER TABLE guests ADD COLUMN feed_token TEXT;
UPDATE guests SET feed_token = lower(hex(randomblob(16))) WHERE feed_token IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_guests_feed_token ON guests(feed_token);
