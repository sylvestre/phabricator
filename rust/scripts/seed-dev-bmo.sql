-- BMO accounts of alice (BMO user 11) and bob (BMO user 12), linked like the
-- demo's phab-bot and conduit accounts, so the bug IDs of their revisions
-- are checked with BMO (rust/docker/fake-bmo, the fake-bmo service at
-- http://bmo.test) as they are in production: DifferentialBugzillaBugIDValidator
-- asks BMO for users who aren't administrators. Carol keeps no account,
-- which PHP refuses. For parity/writes/mozphab-users-alice.json (alice's token)
-- and parity/writes/mozphab-no-bmo.json (carol's token). Load it after
-- scripts/seed-dev-stack.sh; loading it twice changes nothing:
--
--   docker exec -i phabricator-phabdb-1 sh -c 'mysql -uroot -ppassword' \
--     < rust/scripts/seed-dev-bmo.sql
--
-- identifierHash is PhabricatorHash::digestForIndex() of identifierRaw.

INSERT IGNORE INTO phabricator_user.user_externalaccount (phid, userPHID,
  accountType, accountDomain, accountSecret, accountID, displayName,
  dateCreated, dateModified, username, realName, email, emailVerified,
  accountURI, profileImagePHID, properties, providerConfigPHID)
SELECT account.phid, user.phid, 'bmo', config.providerDomain,
  account.secret, account.bmo_id, NULL, 1794602000, 1794602000,
  account.username, user.realName, account.email, 0, NULL, NULL, '[]',
  config.phid
FROM (SELECT 'PHID-XUSR-paritybmoalice' AS phid, 'alice' AS name,
        '11' AS bmo_id, 'alice' AS username, 'alice@bmo.test' AS email,
        'paritybmoalicesecretparitybmoali' AS secret
      UNION ALL SELECT 'PHID-XUSR-paritybmobob', 'bob', '12', 'bob',
        'bob@bmo.test', 'paritybmobobsecretparitybmobobse') AS account
JOIN phabricator_user.user user ON user.userName = account.name
JOIN phabricator_auth.auth_providerconfig config
  ON config.providerClass = 'PhabricatorBMOAuthProvider';

INSERT IGNORE INTO phabricator_user.user_externalaccountidentifier (phid,
  externalAccountPHID, providerConfigPHID, identifierHash, identifierRaw,
  dateCreated, dateModified)
SELECT identifier.phid, identifier.account, config.phid, identifier.hash,
  identifier.raw, 1794602000, 1794602000
FROM (SELECT 'PHID-XIDT-paritybmoalice' AS phid,
        'PHID-XUSR-paritybmoalice' AS account, 'nW7h9tV83X0P' AS hash,
        '11' AS raw
      UNION ALL SELECT 'PHID-XIDT-paritybmobob', 'PHID-XUSR-paritybmobob',
        'Xi0rAZaG9CoF', '12') AS identifier
JOIN phabricator_auth.auth_providerconfig config
  ON config.providerClass = 'PhabricatorBMOAuthProvider';
