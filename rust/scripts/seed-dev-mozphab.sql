-- The admin's diffs and revisions for the write-parity scenarios of the
-- calls `moz-phab submit` makes (parity/writes/mozphab.json), which run
-- with the admin's API token: an administrator's Bugzilla bug ID is not
-- checked with BMO, and only the author may request review. Load it after
-- scripts/seed-dev-stack.sh:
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
