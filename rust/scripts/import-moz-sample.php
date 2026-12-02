<?php
// Replays a sample of public revisions of phabricator.services.mozilla.com
// (moz-sample.json, from import-moz-sample-fetch.py) into the development
// stack through PHP's own Conduit methods, then restores their original
// dates, statuses and bug IDs. Users get @example.com addresses. Run inside
// the phabricator container:
//
//   docker exec phabricator-phabricator-1 mkdir -p /tmp/moz-import
//   docker cp moz-sample.json phabricator-phabricator-1:/tmp/moz-import/
//   docker cp import-moz-sample.php phabricator-phabricator-1:/tmp/moz-import/
//   docker exec phabricator-phabricator-1 php /tmp/moz-import/import-moz-sample.php

require_once '/app/phabricator/scripts/init/init-script.php';

$data = json_decode(file_get_contents('/tmp/moz-import/moz-sample.json'), true);
$omnipotent = PhabricatorUser::getOmnipotentUser();
$conn = id(new DifferentialRevision())->establishConnection('w');

function seed_user($username, $real_name) {
  $user = id(new PhabricatorUser())->loadOneWhere('userName = %s', $username);
  if (!$user) {
    $user = id(new PhabricatorUser())
      ->setUsername($username)
      ->setRealName($real_name)
      ->setIsApproved(1);
    $email = id(new PhabricatorUserEmail())
      ->setAddress($username.'@example.com')
      ->setIsVerified(1);
    id(new PhabricatorUserEditor())
      ->setActor(PhabricatorUser::getOmnipotentUser())
      ->createNewUser($user, $email);
  }
  return id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withPHIDs(array($user->getPHID()))
    ->needUserSettings(true)
    ->executeOne();
}

function seed_project($name, PhabricatorUser $actor) {
  $existing = id(new PhabricatorProjectQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withNames(array($name))
    ->executeOne();
  if ($existing) {
    return $existing->getPHID();
  }
  $result = call('project.edit', array(
    'transactions' => array(array('type' => 'name', 'value' => $name)),
  ), $actor);
  return $result['object']['phid'];
}

function call($method, array $params, PhabricatorUser $user) {
  return id(new ConduitCall($method, $params))->setUser($user)->execute();
}

function max_xaction_id($conn) {
  $row = queryfx_one($conn,
    'SELECT MAX(id) id FROM phabricator_differential.differential_transaction');
  return (int)$row['id'];
}

// Gives the transactions written since $after (and their comments and
// inlines) the original date.
function redate($conn, $after, $epoch) {
  queryfx($conn,
    'UPDATE phabricator_differential.differential_transaction_comment c
      JOIN phabricator_differential.differential_transaction x
        ON c.transactionPHID = x.phid
      SET c.dateCreated = %d, c.dateModified = %d WHERE x.id > %d',
    $epoch, $epoch, $after);
  queryfx($conn,
    'UPDATE phabricator_differential.differential_transaction
      SET dateCreated = %d, dateModified = %d WHERE id > %d',
    $epoch, $epoch, $after);
}

function text_of(array $xaction) {
  foreach ($xaction['comments'] as $comment) {
    if (!$comment['removed']) {
      return $comment['content']['raw'];
    }
  }
  return null;
}

$admin = id(new PhabricatorUser())->loadOneWhere('userName = %s', 'admin');
$admin = seed_user('admin', $admin->getRealName());

// Users and reviewer groups.
$users = array();
foreach ($data['users'] as $person) {
  $users[$person['phid']] = seed_user(
    $person['fields']['username'],
    $person['fields']['realName']);
}
$projects = array();
foreach ($data['handles'] as $phid => $handle) {
  if (strncmp($phid, 'PHID-PROJ-', 10) == 0) {
    $projects[$phid] = seed_project(ltrim($handle['name'], '#'), $admin);
  }
}
echo count($users)." users, ".count($projects)." projects\n";

$special = array('accept', 'request-changes', 'resign', 'plan-changes',
  'request-review', 'abandon', 'reclaim', 'commandeer', 'reopen');

// Oldest updates first, so the most recent revision gets the highest ID.
$revisions = array_reverse($data['revisions']);
// ONLY=n imports the n oldest revisions of the sample, to try it out.
if (getenv('ONLY')) {
  $revisions = array_slice($revisions, 0, (int)getenv('ONLY'));
}
foreach ($revisions as $sample) {
  $remote = $sample['revision'];
  $fields = $remote['fields'];
  $author = idx($users, $fields['authorPHID']);
  if (!$author) {
    echo "skip D{$remote['id']}: unknown author\n";
    continue;
  }

  // Diffs, created up front by the author.
  $diffs = array();
  foreach ($sample['diffs'] as $diff) {
    $raw = $sample['raw'][$diff['id']];
    $local = call('differential.createrawdiff', array('diff' => $raw), $author);
    $diffs[$diff['phid']] = array(
      'id' => $local['id'],
      'phid' => $local['phid'],
      'remote' => $diff['id'],
      'epoch' => $diff['fields']['dateCreated'],
    );
    queryfx($conn,
      'UPDATE phabricator_differential.differential_diff
        SET dateCreated = %d, dateModified = %d WHERE id = %d',
      $diff['fields']['dateCreated'], $diff['fields']['dateCreated'],
      $local['id']);
  }
  $by_remote_id = ipull($diffs, null, 'remote');
  $first = head($diffs);

  // The revision, with its current title, summary and reviewers.
  $reviewers = array();
  foreach ($remote['attachments']['reviewers']['reviewers'] as $r) {
    $phid = $r['reviewerPHID'];
    $local = isset($users[$phid])
      ? $users[$phid]->getPHID()
      : idx($projects, $phid);
    if ($local && $local != $author->getPHID()) {
      $reviewers[] = $r['isBlocking'] ? 'blocking('.$local.')' : $local;
    }
  }
  $test_plan = $fields['testPlan'];
  $before = max_xaction_id($conn);
  $created = call('differential.revision.edit', array(
    'transactions' => array_merge(array(
      array('type' => 'update', 'value' => $first['phid']),
      array('type' => 'title', 'value' => $fields['title']),
      array('type' => 'summary', 'value' => $fields['summary']),
      array('type' => 'testPlan',
        'value' => strlen($test_plan) ? $test_plan : 'N/A'),
      array('type' => 'view', 'value' => 'public'),
      array('type' => 'edit', 'value' => 'users'),
    ), $reviewers
      ? array(array('type' => 'reviewers.set', 'value' => $reviewers))
      : array()),
  ), $author);
  $id = $created['object']['id'];
  $phid = $created['object']['phid'];
  call('differential.revision.edit', array(
    'objectIdentifier' => $phid,
    'transactions' => array(array('type' => 'request-review', 'value' => true)),
  ), $author);
  redate($conn, $before, $fields['dateCreated']);
  $attached = array($first['phid'] => true);

  // The history, oldest first, one call per transaction group.
  $groups = array();
  foreach (array_reverse($sample['transactions']) as $x) {
    $key = $x['groupID'] ? $x['groupID'] : 'x'.$x['id'];
    $groups[$key][] = $x;
  }
  $failed = 0;
  foreach ($groups as $group) {
    $head = head($group);
    $actor = idx($users, $head['authorPHID']);
    if (!$actor) {
      continue;
    }
    $epoch = $head['dateCreated'];
    $before = max_xaction_id($conn);
    try {
      $comment = null;
      $actions = array();
      $inlines = 0;
      foreach ($group as $x) {
        switch ($x['type']) {
          case 'update':
            $new = $x['fields']['new'];
            if (isset($diffs[$new]) && !isset($attached[$new])) {
              $attached[$new] = true;
              $actions[] = array('type' => 'update', 'value' => $diffs[$new]['phid']);
            }
            break;
          case 'comment':
            $comment = text_of($x);
            break;
          case 'inline':
            $text = text_of($x);
            $diff = idx($by_remote_id, $x['fields']['diff']['id']);
            if ($text === null || !$diff) {
              break;
            }
            call('differential.createinline', array(
              'revisionID' => $id,
              'diffID' => $diff['id'],
              'filePath' => $x['fields']['path'],
              'isNewFile' => true,
              'lineNumber' => $x['fields']['line'],
              'lineLength' => $x['fields']['length'],
              'content' => $text,
            ), $actor);
            $inlines++;
            break;
          default:
            if (in_array($x['type'], $special)) {
              $type = $x['type'] == 'request-changes' ? 'reject' : $x['type'];
              $actions[] = array('type' => $type, 'value' => true);
            }
        }
      }
      if ($inlines) {
        call('differential.createcomment', array(
          'revision_id' => $id,
          'message' => (string)$comment,
          'attach_inlines' => true,
        ), $actor);
        $comment = null;
      }
      if ($comment !== null) {
        array_unshift($actions, array('type' => 'comment', 'value' => $comment));
      }
      foreach ($actions as $action) {
        try {
          call('differential.revision.edit', array(
            'objectIdentifier' => $phid,
            'transactions' => array($action),
          ), $actor);
        } catch (PhabricatorApplicationTransactionValidationException $ex) {
          // No effect on production's later state either (e.g. already
          // under review); nothing to replay.
        }
      }
    } catch (Exception $ex) {
      $failed++;
      echo "  ".implode(',', ipull($group, 'type')).": ".get_class($ex).": ".substr(str_replace("\n", " ", $ex->getMessage()), 0, 300)."\n";
    }
    redate($conn, $before, $epoch);
  }

  // The final state, as on production.
  queryfx($conn,
    'UPDATE phabricator_differential.differential_revision
      SET status = %s, testPlan = %s, dateCreated = %d, dateModified = %d
      WHERE id = %d',
    $fields['status']['value'], $test_plan, $fields['dateCreated'],
    $fields['dateModified'], $id);
  $bug = idx($fields, 'bugzilla.bug-id');
  if ($bug) {
    queryfx($conn,
      'INSERT IGNORE INTO phabricator_differential.differential_customfieldstorage
        (objectPHID, fieldIndex, fieldValue) VALUES (%s, %s, %s)',
      $phid, PhabricatorHash::digestForIndex('differential:bugzilla-bug-id'),
      $bug);
  }
  echo "D{$remote['id']} -> D{$id} ({$fields['status']['value']}, ".
    count($diffs)." diffs, ".count($groups)." groups, {$failed} failed)\n";
}
