-- The admin's diffs and revisions for the write-parity scenarios of the
-- calls `moz-phab submit` makes (parity/writes/mozphab.json), which run
-- with the admin's API token: an administrator's Bugzilla bug ID is not
-- checked with BMO, and only the author may request review; and alice's,
-- for parity/writes/mozphab-users-alice.json (see the end). Load it after
-- scripts/seed-dev-stack.sh; loading it twice changes nothing:
--
--   docker exec -i phabricator-phabdb-1 sh -c 'mysql -uroot -ppassword' \
--     < rust/scripts/seed-dev-mozphab.sql
--
-- 9101 and 9104: unattached diffs in R2, a change to the README with its
-- local commit, for the new revisions and the updates.
-- D9101: a draft (never broadcast) on diff 9102, which bob reviews.
-- D9102: changes planned on diff 9103, which bob rejected and carol
-- accepted.

INSERT IGNORE INTO phabricator_differential.differential_diff (id, phid,
  revisionID, authorPHID, repositoryPHID, sourceMachine, sourcePath,
  sourceControlSystem, sourceControlBaseRevision, sourceControlPath,
  lintStatus, unitStatus, lineCount, branch, bookmark, creationMethod,
  dateCreated, dateModified, description, repositoryUUID, viewPolicy,
  commitPHID)
SELECT diff.id, diff.phid, diff.revisionID, user.phid,
  'PHID-REPO-paritygit000000', 'http://phabricator.test', '/home/admin/fab',
  'git', '7b22790', '/', 0, 0, diff.line_count, 'HEAD', NULL, 'moz-phab-git',
  1794602000, 1794602000, NULL, 'uuid-parity-git', user.phid, NULL
FROM (SELECT 9101 AS id, 'PHID-DIFF-paritymozphab01' AS phid,
        NULL AS revisionID, 2 AS line_count
      UNION ALL SELECT 9102, 'PHID-DIFF-paritymozphab02', 9101, 2
      UNION ALL SELECT 9103, 'PHID-DIFF-paritymozphab03', 9102, 2
      UNION ALL SELECT 9104, 'PHID-DIFF-paritymozphab04', NULL, 3) AS diff
JOIN phabricator_user.user user ON user.userName = 'admin';

INSERT IGNORE INTO phabricator_differential.differential_changeset (id, diffID,
  oldFile, filename, awayPaths, changeType, fileType, metadata, oldProperties,
  newProperties, addLines, delLines, dateCreated, dateModified, phid) VALUES
(91011, 9101, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab011'),
(91021, 9102, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab021'),
(91031, 9103, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab031'),
(91041, 9104, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  2, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab041');

INSERT IGNORE INTO phabricator_differential.differential_hunk (id, changesetID,
  oldOffset, oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat,
  data, dateCreated, dateModified) VALUES
(91011, 91011, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+contract line\n', 1794602000, 1794602000),
(91021, 91021, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+draft line\n', 1794602000, 1794602000),
(91031, 91031, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+planned line\n', 1794602000, 1794602000),
(91041, 91041, 1, 1, 1, 3, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+contract line\n+review fix\n', 1794602000,
  1794602000);

-- As PHP stores what moz-phab sends: the float time is an integer.
INSERT IGNORE INTO phabricator_differential.differential_diffproperty (id,
  diffID, name, data, dateCreated, dateModified) VALUES
(91011, 9101, 'local:commits',
  '{"6b80fbab9d109cc044077811fdabb947d062d428":{"author":"Alice","authorEmail":"alice@example.com","time":1795176000,"summary":"Bug 1002 - Fabrique contract change r?bob","message":"Bug 1002 - Fabrique contract change r?bob","commit":"6b80fbab9d109cc044077811fdabb947d062d428","parents":["7b22790"],"tree":"d2b7696ec616a45947691f0f0e13d9182ca7b2b5"}}',
  1794602000, 1794602000),
(91041, 9104, 'local:commits',
  '{"3f8bb2b9e4deaf0e000152d8e5df393041ec76db":{"author":"Alice","authorEmail":"alice@example.com","time":1795176000,"summary":"Bug 1002 - Mozphab change","message":"Bug 1002 - Mozphab change","commit":"3f8bb2b9e4deaf0e000152d8e5df393041ec76db","parents":["7b22790"],"tree":"d2029d25002ba76b4c3d53ad589f142ec1fd5071"}}',
  1794602000, 1794602000);

INSERT IGNORE INTO phabricator_differential.differential_revision (id, title,
  phid, status, summary, testPlan, authorPHID, lastReviewerPHID, lineCount,
  dateCreated, dateModified, attached, mailKey, branchName, viewPolicy,
  editPolicy, repositoryPHID, properties, activeDiffPHID)
SELECT revision.id, revision.title, revision.phid, revision.status, '',
  'Ran the contract.', user.phid, NULL, 2, 1794602000, 1794602000, '[]',
  'mozphabmozphabmozphabmozphabmozphabmozph', NULL, 'users', 'users',
  'PHID-REPO-paritygit000000', revision.properties, revision.diff
FROM (SELECT 9101 AS id, 'Bug 1002 - Mozphab draft' AS title,
        'PHID-DREV-paritymozphab01' AS phid, 'draft' AS status,
        '{"draft.broadcast":false,"lines.added":1,"lines.removed":0}'
          AS properties,
        'PHID-DIFF-paritymozphab02' AS diff
      UNION ALL SELECT 9102, 'Bug 1002 - Mozphab planned',
        'PHID-DREV-paritymozphab02', 'changes-planned',
        '{"draft.broadcast":true,"lines.added":1,"lines.removed":0}',
        'PHID-DIFF-paritymozphab03') AS revision
JOIN phabricator_user.user user ON user.userName = 'admin';

INSERT IGNORE INTO phabricator_differential.differential_reviewer (id,
  revisionPHID, reviewerPHID, reviewerStatus, dateCreated, dateModified,
  options, lastActionDiffPHID, lastCommentDiffPHID, lastActorPHID, voidedPHID)
SELECT reviewer.id, reviewer.revision, user.phid, reviewer.status, 1794602000,
  1794602000, '[]', reviewer.diff, NULL,
  IF(reviewer.status = 'added', NULL, user.phid), NULL
FROM (SELECT 91011 AS id, 'PHID-DREV-paritymozphab01' AS revision,
        'bob' AS name, 'added' AS status, NULL AS diff
      UNION ALL SELECT 91021, 'PHID-DREV-paritymozphab02', 'bob', 'rejected',
        'PHID-DIFF-paritymozphab03'
      UNION ALL SELECT 91022, 'PHID-DREV-paritymozphab02', 'carol', 'accepted',
        'PHID-DIFF-paritymozphab03') AS reviewer
JOIN phabricator_user.user user ON user.userName = reviewer.name;

-- The --wip scenarios of the admin (parity/writes/mozphab.json):
-- D9103: under review on diff 9105, which bob rejected and carol accepted.
-- D9104: changes planned on diff 9106 before it ever broadcast (a --wip
-- creation), which the next submit without --wip publishes.
--
-- Alice's, for parity/writes/mozphab-users-alice.json (her token, after
-- scripts/seed-dev-bmo.sql), whose bug IDs PHP checks with BMO:
-- 9111 and 9113: her unattached diffs, for new revisions and updates.
-- D9111: under review on diff 9112, for bug 1890001, which bob reviews.

INSERT IGNORE INTO phabricator_differential.differential_diff (id, phid,
  revisionID, authorPHID, repositoryPHID, sourceMachine, sourcePath,
  sourceControlSystem, sourceControlBaseRevision, sourceControlPath,
  lintStatus, unitStatus, lineCount, branch, bookmark, creationMethod,
  dateCreated, dateModified, description, repositoryUUID, viewPolicy,
  commitPHID)
SELECT diff.id, diff.phid, diff.revisionID, user.phid,
  'PHID-REPO-paritygit000000', 'http://phabricator.test', diff.path,
  'git', '7b22790', '/', 0, 0, 2, 'HEAD', NULL, 'moz-phab-git',
  1794602000, 1794602000, NULL, 'uuid-parity-git', user.phid, NULL
FROM (SELECT 9105 AS id, 'PHID-DIFF-paritymozphab05' AS phid,
        9103 AS revisionID, 'admin' AS name, '/home/admin/fab' AS path
      UNION ALL SELECT 9106, 'PHID-DIFF-paritymozphab06', 9104, 'admin',
        '/home/admin/fab'
      UNION ALL SELECT 9111, 'PHID-DIFF-paritymozphab11', NULL, 'alice',
        '/home/alice/fab'
      UNION ALL SELECT 9112, 'PHID-DIFF-paritymozphab12', 9111, 'alice',
        '/home/alice/fab'
      UNION ALL SELECT 9113, 'PHID-DIFF-paritymozphab13', NULL, 'alice',
        '/home/alice/fab') AS diff
JOIN phabricator_user.user user ON user.userName = diff.name;

INSERT IGNORE INTO phabricator_differential.differential_changeset (id, diffID,
  oldFile, filename, awayPaths, changeType, fileType, metadata, oldProperties,
  newProperties, addLines, delLines, dateCreated, dateModified, phid) VALUES
(91051, 9105, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab051'),
(91061, 9106, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab061'),
(91111, 9111, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab111'),
(91121, 9112, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab121'),
(91131, 9113, 'README', 'README', '[]', 2, 1, '{"line:first":2}', '[]', '[]',
  1, 0, 1794602000, 1794602000, 'PHID-DCNG-paritymozphab131');

INSERT IGNORE INTO phabricator_differential.differential_hunk (id, changesetID,
  oldOffset, oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat,
  data, dateCreated, dateModified) VALUES
(91051, 91051, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+review line\n', 1794602000, 1794602000),
(91061, 91061, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+wip line\n', 1794602000, 1794602000),
(91111, 91111, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+alice line\n', 1794602000, 1794602000),
(91121, 91121, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+alice review line\n', 1794602000, 1794602000),
(91131, 91131, 1, 1, 1, 2, 'text', 'utf8', 'byte',
  ' # Fabrique contract\n+alice fix\n', 1794602000, 1794602000);

INSERT IGNORE INTO phabricator_differential.differential_diffproperty (id,
  diffID, name, data, dateCreated, dateModified) VALUES
(91111, 9111, 'local:commits',
  '{"0a1b2c3d4e5f60718293a4b5c6d7e8f901234567":{"author":"Alice","authorEmail":"alice@example.com","time":1795176000,"summary":"Bug 1002 - Alice change","message":"Bug 1002 - Alice change","commit":"0a1b2c3d4e5f60718293a4b5c6d7e8f901234567","parents":["7b22790"],"tree":"1a2b3c4d5e6f708192a3b4c5d6e7f80912345678"}}',
  1794602000, 1794602000),
(91131, 9113, 'local:commits',
  '{"1b2c3d4e5f60718293a4b5c6d7e8f9012345678a":{"author":"Alice","authorEmail":"alice@example.com","time":1795176000,"summary":"Bug 1890001 - Alice fix","message":"Bug 1890001 - Alice fix","commit":"1b2c3d4e5f60718293a4b5c6d7e8f9012345678a","parents":["7b22790"],"tree":"2a3b4c5d6e7f8091a2b3c4d5e6f7081923456789"}}',
  1794602000, 1794602000);

INSERT IGNORE INTO phabricator_differential.differential_revision (id, title,
  phid, status, summary, testPlan, authorPHID, lastReviewerPHID, lineCount,
  dateCreated, dateModified, attached, mailKey, branchName, viewPolicy,
  editPolicy, repositoryPHID, properties, activeDiffPHID)
SELECT revision.id, revision.title, revision.phid, revision.status, '',
  'Ran the contract.', user.phid, NULL, 2, 1794602000, 1794602000, '[]',
  'mozphabmozphabmozphabmozphabmozphabmozph', NULL, 'users', 'users',
  'PHID-REPO-paritygit000000', revision.properties, revision.diff
FROM (SELECT 9103 AS id, 'Bug 1002 - Mozphab review' AS title,
        'PHID-DREV-paritymozphab03' AS phid, 'needs-review' AS status,
        '{"draft.broadcast":true,"lines.added":1,"lines.removed":0}'
          AS properties,
        'PHID-DIFF-paritymozphab05' AS diff, 'admin' AS name
      UNION ALL SELECT 9104, 'Bug 1002 - Mozphab wip',
        'PHID-DREV-paritymozphab04', 'changes-planned',
        '{"draft.broadcast":false,"lines.added":1,"lines.removed":0}',
        'PHID-DIFF-paritymozphab06', 'admin'
      UNION ALL SELECT 9111, 'Bug 1890001 - Alice review',
        'PHID-DREV-paritymozphab11', 'needs-review',
        '{"draft.broadcast":true,"lines.added":1,"lines.removed":0}',
        'PHID-DIFF-paritymozphab12', 'alice') AS revision
JOIN phabricator_user.user user ON user.userName = revision.name;

INSERT IGNORE INTO phabricator_differential.differential_reviewer (id,
  revisionPHID, reviewerPHID, reviewerStatus, dateCreated, dateModified,
  options, lastActionDiffPHID, lastCommentDiffPHID, lastActorPHID, voidedPHID)
SELECT reviewer.id, reviewer.revision, user.phid, reviewer.status, 1794602000,
  1794602000, '[]', reviewer.diff, NULL,
  IF(reviewer.status = 'added', NULL, user.phid), NULL
FROM (SELECT 91031 AS id, 'PHID-DREV-paritymozphab03' AS revision,
        'bob' AS name, 'rejected' AS status,
        'PHID-DIFF-paritymozphab05' AS diff
      UNION ALL SELECT 91032, 'PHID-DREV-paritymozphab03', 'carol',
        'accepted', 'PHID-DIFF-paritymozphab05'
      UNION ALL SELECT 91041, 'PHID-DREV-paritymozphab04', 'bob', 'added',
        NULL
      UNION ALL SELECT 91111, 'PHID-DREV-paritymozphab11', 'bob', 'added',
        NULL) AS reviewer
JOIN phabricator_user.user user ON user.userName = reviewer.name;

-- D9111's bug: `differential:bugzilla-bug-id`, whose index is
-- digestForIndex() of the key.
INSERT IGNORE INTO phabricator_differential.differential_customfieldstorage
  (objectPHID, fieldIndex, fieldValue) VALUES
('PHID-DREV-paritymozphab11', 'zdMFYM6423ua', '1890001');
