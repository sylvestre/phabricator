#!/bin/bash
# Makes a parity copy a public install, as Mozilla's is, for
# `page-compare.py --viewer-pages anonymous`:
#
#   rust/scripts/seed-public-install.sh <prefix>
#
# - `policy.allow-public` on (`bin/config set --database`, as production
#   sets it), then the copy's Rust service restarted to read it;
# - the "secure-revision" project public (on a public install every tagged
#   revision queries it: when logged-out visitors can't see it, PHP shows
#   them the login page instead of the revision), and the reviewer
#   projects but `webrtc-reviewers` (D9112 keeps a restricted reviewer);
# - R2 (Parity Git) public, for the Diffusion pages;
# - an OAuth application for the BMO provider (as `login-pages.json` sets
#   one), so the login page a visitor gets for what they can't see is
#   Rust's too.
#
# Everything else keeps the dump's policies: revisions with a custom policy
# (D1-D7), `users` (D50), projects visible to a project (3-5) and files no
# one sees, which logged-out visitors can't see.
#
# Run it on a copy used for nothing else: logged-in users see the same
# objects, but policy names and icons change on their pages.
set -euo pipefail

p=${1:?usage: seed-public-install.sh <prefix>}
[[ "$p" =~ ^[a-z][a-z0-9]*$ && "$p" != phabricator* ]] || { echo "bad prefix: $p" >&2; exit 2; }
MYSQL="mysql -uroot -ppassword"

docker exec "$p-php" sh -c 'cd /app/phabricator && ./bin/config set --database policy.allow-public true' >/dev/null
docker exec "$p-db" $MYSQL -e "
  UPDATE phabricator_project.project SET viewPolicy = 'public'
    WHERE name = 'secure-revision'
      OR (name LIKE '%-reviewers' AND name <> 'webrtc-reviewers');
  UPDATE phabricator_repository.repository SET viewPolicy = 'public' WHERE id = 2;
  UPDATE phabricator_auth.auth_providerconfig
    SET properties = '{\"oauth:app:id\":\"fabclient\",\"oauth:app:secret\":\"fabsecret\"}'
    WHERE providerClass = 'PhabricatorBMOAuthProvider';
" 2>/dev/null
docker restart "$p-rust" >/dev/null
for _ in $(seq 30); do
  docker exec "$p-nginx" wget -qO /dev/null http://phab-rust:8080/status 2>/dev/null && break
  sleep 1
done
echo "seed-public-install: $p is a public install"
