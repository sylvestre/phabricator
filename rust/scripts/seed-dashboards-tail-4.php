<?php
// Seeds what `wip/dashboards-tail-4` checks: the edits users make of the
// dashboards, panels and portals they share with a team. Tag changes
// which add and remove projects at once ("edited projects, added ...;
// removed ..."), and view and edit policies set to a project the author
// is a member of (the header's policy, the timeline's "changed the
// visibility from ... to <project> (Project)"), on dashboards, a text
// panel and a portal; and a dashboard visible to administrators only.
// The projects are the dump's: "Build Reviewers" (bob is a member),
// "Frontend Reviewers" (alice), "dom-core-reviewers" and
// "permissions-reviewers". It makes its own objects, named "Tail4: ...",
// and changes no other. Goes through PHP's editors, as the edit forms
// do. Run inside the phabricator container of a copy, after the other
// dashboard seeds if they run (it needs none of them):
//
//   docker exec -i <php container> php -- < rust/scripts/seed-dashboards-tail-4.php
//
// Runs once: it stops if a dashboard named "Tail4: ..." exists. Prints
// the objects it made.

require_once '/app/phabricator/scripts/init/init-script.php';

function load_user($username) {
  $user = id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withUsernames(array($username))
    ->executeOne();
  if (!$user) {
    throw new Exception("No user \"{$username}\".");
  }
  return $user;
}

function apply($editor, $object, array $xactions, PhabricatorUser $actor) {
  $editor
    ->setActor($actor)
    ->setContentSource(
      PhabricatorContentSource::newForSource(
        PhabricatorWebContentSource::SOURCECONST))
    ->setContinueOnNoEffect(true)
    ->setContinueOnMissingFields(true)
    ->applyTransactions($object, $xactions);
  return $object;
}

function project_phid($name) {
  // seed-projects-tail.py, earlier in the tag run, renames the dump's
  // "Build Reviewers": accept either name.
  $renamed = array('Build Reviewers' => 'Build <Reviewers> & co');
  $names = array($name);
  if (isset($renamed[$name])) {
    $names[] = $renamed[$name];
  }
  $project = head(id(new PhabricatorProjectQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withNames($names)
    ->execute());
  if (!$project) {
    throw new Exception("No project \"{$name}\".");
  }
  return $project->getPHID();
}

function project_phids(array $names) {
  return array_map('project_phid', $names);
}

function tag_xaction($template, $op, array $names) {
  return id(clone $template)
    ->setTransactionType(PhabricatorTransactions::TYPE_EDGE)
    ->setMetadataValue(
      'edge:type',
      PhabricatorProjectObjectHasProjectEdgeType::EDGECONST)
    ->setNewValue(array($op => array_fuse(project_phids($names))));
}

function policy_xaction($template, $type, $policy) {
  return id(clone $template)
    ->setTransactionType($type)
    ->setNewValue($policy);
}

function new_dashboard($name, PhabricatorUser $actor, array $more = array()) {
  $dashboard = PhabricatorDashboard::initializeNewDashboard($actor);
  $template = new PhabricatorDashboardTransaction();
  $xactions = array_merge(
    array(
      id(clone $template)
        ->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
      id(clone $template)
        ->setTransactionType(
          PhabricatorDashboardNameTransaction::TRANSACTIONTYPE)
        ->setNewValue($name),
    ),
    $more);
  return apply(
    new PhabricatorDashboardTransactionEditor(),
    $dashboard,
    $xactions,
    $actor);
}

function edit_dashboard($dashboard, array $xactions, PhabricatorUser $actor) {
  return apply(
    new PhabricatorDashboardTransactionEditor(),
    $dashboard,
    $xactions,
    $actor);
}

$admin = load_user('admin');
$alice = load_user('alice');
$bob = load_user('bob');
$omnipotent = PhabricatorUser::getOmnipotentUser();

foreach (id(new PhabricatorDashboardQuery())->setViewer($omnipotent)
  ->execute() as $dashboard) {
  if (!strncmp($dashboard->getName(), 'Tail4: ', 7)) {
    echo "Already seeded.\n";
    exit(0);
  }
}

$dx = new PhabricatorDashboardTransaction();
$view = PhabricatorTransactions::TYPE_VIEW_POLICY;
$edit = PhabricatorTransactions::TYPE_EDIT_POLICY;

// Tags replaced from the edit form: one for one, then two for one.
$swapped = new_dashboard(
  'Tail4: Swapped Tags',
  $alice,
  array(tag_xaction($dx, '=', array('dom-core-reviewers'))));
edit_dashboard(
  $swapped,
  array(tag_xaction($dx, '=', array('Build Reviewers'))),
  $alice);
edit_dashboard(
  $swapped,
  array(
    tag_xaction($dx, '=', array('Frontend Reviewers', 'permissions-reviewers')),
  ),
  $alice);
echo 'dashboard '.$swapped->getID().' '.$swapped->getName()."\n";

// Shared with alice's team: visible to it, then editable by it too.
$team = new_dashboard(
  'Tail4: Frontend Team',
  $alice,
  array(policy_xaction($dx, $view, project_phid('Frontend Reviewers'))));
edit_dashboard(
  $team,
  array(policy_xaction($dx, $edit, project_phid('Frontend Reviewers'))),
  $alice);
echo 'dashboard '.$team->getID().' '.$team->getName()."\n";

// Shared, then shared with all users again.
$opened = new_dashboard('Tail4: Opened Again', $alice);
edit_dashboard(
  $opened,
  array(policy_xaction($dx, $view, project_phid('Frontend Reviewers'))),
  $alice);
edit_dashboard(
  $opened,
  array(policy_xaction($dx, $view, 'users')),
  $alice);
echo 'dashboard '.$opened->getID().' '.$opened->getName()."\n";

// Administrators only.
$admins = new_dashboard(
  'Tail4: Administrators',
  $admin,
  array(policy_xaction($dx, $view, 'admin')));
echo 'dashboard '.$admins->getID().' '.$admins->getName()."\n";

// A text panel bob shares with his team.
$px = new PhabricatorDashboardPanelTransaction();
$panel = PhabricatorDashboardPanel::initializeNewPanel($bob)
  ->setPanelType('text');
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $panel,
  array(
    id(clone $px)->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
    id(clone $px)
      ->setTransactionType(
        PhabricatorDashboardPanelNameTransaction::TRANSACTIONTYPE)
      ->setNewValue('Tail4: Build Team Notes'),
    id(clone $px)
      ->setTransactionType('text.text')
      ->setNewValue('Notes of the **build** team.'),
  ),
  $bob);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $panel,
  array(policy_xaction($px, $view, project_phid('Build Reviewers'))),
  $bob);
echo 'panel W'.$panel->getID().' '.$panel->getName()."\n";

// A portal with its tags replaced and its edit policy given to a team.
$ox = new PhabricatorDashboardPortalTransaction();
$portal = PhabricatorDashboardPortal::initializeNewPortal();
apply(
  new PhabricatorDashboardPortalEditor(),
  $portal,
  array(
    id(clone $ox)->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
    id(clone $ox)
      ->setTransactionType(
        PhabricatorDashboardPortalNameTransaction::TRANSACTIONTYPE)
      ->setNewValue('Tail4: Frontend Portal'),
    tag_xaction($ox, '=', array('dom-core-reviewers')),
  ),
  $alice);
apply(
  new PhabricatorDashboardPortalEditor(),
  $portal,
  array(
    tag_xaction($ox, '=', array('Frontend Reviewers')),
    policy_xaction($ox, $edit, project_phid('Frontend Reviewers')),
  ),
  $alice);
echo 'portal '.$portal->getID().' '.$portal->getName()."\n";
