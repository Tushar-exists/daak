#!/usr/bin/env bash
# Nightly logical backup of the Daak database, kept 14 days locally and copied off-box.
# Point-in-time recovery comes from the streaming replica + WAL archive (docs/DEPLOY.md); this is the
# belt-and-braces copy you can restore anywhere. Run as the postgres user (see smtp-iq-backup.service).
set -euo pipefail
DB="${DB:-smtpiq}"
DIR="${BACKUP_DIR:-/var/backups/smtp-iq}"
KEEP_DAYS="${KEEP_DAYS:-14}"
# Optional: rsync/rclone destination, e.g. "u123456@u123456.your-storagebox.de:smtp-iq/" (SSH key auth).
REMOTE="${BACKUP_REMOTE:-}"

mkdir -p "$DIR"
file="$DIR/$DB-$(date -u +%Y%m%dT%H%M%SZ).dump"
pg_dump --format=custom --compress=6 --file="$file.part" "$DB"
mv "$file.part" "$file"
# Prove the dump is readable (lists the archive's table of contents).
pg_restore --list "$file" > /dev/null
find "$DIR" -name "$DB-*.dump" -mtime +"$KEEP_DAYS" -delete
if [ -n "$REMOTE" ]; then
	rsync -a --partial -e "ssh -p 23 -o BatchMode=yes" "$file" "$REMOTE"
fi
echo "backup ok: $file ($(du -h "$file" | cut -f1))"
