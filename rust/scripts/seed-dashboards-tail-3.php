<?php
// Seeds what `wip/dashboards-tail-3` checks, after `seed-wide-dashboards.php`
// and `seed-dashboards-tail-2.php`: tags on dashboards and on the portal,
// added and removed one at a time and several at once (the timelines'
// tag titles), a dashboard with more tags than the list shows, and one
// tagged with a project only its members see; then the builtin
// quick-create forms saved: "Create Project" renamed "New Project", and
// "Create Repository" renamed "New Repository" and visible to
// administrators only (the favorites' items, the main menu's favorites
// and the menus' form items find them under their builtin key, by ID).
// The projects are the
// dump's: "Build Reviewers", "Frontend Reviewers", "dom-core-reviewers",
// "permissions-reviewers", "tabbrowser-reviewers" (all users) and
// "bmo-core-security-release" (its members). Goes through PHP's editors,
// as the edit forms do. Run inside the phabricator container of a copy:
//
//   docker exec -i <php container> php -- < rust/scripts/seed-dashboards-tail-3.php
//
// Runs once: it stops if a dashboard named "Tail3: ..." exists. Prints the
// dashboards it made or tagged.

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

function project_phids(array $names) {
  // seed-projects-tail.py, earlier in the tag run, renames the dump's
  // "Build Reviewers": accept either name.
  $renamed = array('Build Reviewers' => 'Build <Reviewers> & co');
  $projects = id(new PhabricatorProjectQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withNames(array_merge($names, array_values(array_intersect_key(
      $renamed, array_fuse($names)))))
    ->execute();
  $by_name = mpull($projects, 'getPHID', 'getName');
  foreach ($renamed as $from => $to) {
    if (empty($by_name[$from]) && !empty($by_name[$to])) {
      $by_name[$from] = $by_name[$to];
    }
  }
  $phids = array();
  foreach ($names as $name) {
    if (empty($by_name[$name])) {
      throw new Exception("No project \"{$name}\".");
    }
    $phids[] = $by_name[$name];
  }
  return $phids;
}

function tag_xaction($template, $op, array $phids) {
  return id(clone $template)
    ->setTransactionType(PhabricatorTransactions::TYPE_EDGE)
    ->setMetadataValue(
      'edge:type',
      PhabricatorProjectObjectHasProjectEdgeType::EDGECONST)
    ->setNewValue(array($op => array_fuse($phids)));
}

function tag_dashboard($dashboard, $op, array $names, $actor) {
  return apply(
    new PhabricatorDashboardTransactionEditor(),
    $dashboard,
    array(
      tag_xaction(new PhabricatorDashboardTransaction(), $op,
        project_phids($names)),
    ),
    $actor);
}

function new_dashboard($name, array $tags, $actor) {
  $dashboard = PhabricatorDashboard::initializeNewDashboard($actor);
  $template = new PhabricatorDashboardTransaction();
  $xactions = array(
    id(clone $template)
      ->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
    id(clone $template)
      ->setTransactionType(
        PhabricatorDashboardNameTransaction::TRANSACTIONTYPE)
      ->setNewValue($name),
  );
  if ($tags) {
    $xactions[] = tag_xaction($template, '=', project_phids($tags));
  }
  return apply(
    new PhabricatorDashboardTransactionEditor(),
    $dashboard,
    $xactions,
    $actor);
}

$admin = load_user('admin');
$alice = load_user('alice');
$omnipotent = PhabricatorUser::getOmnipotentUser();

$dashboards = array();
foreach (id(new PhabricatorDashboardQuery())->setViewer($omnipotent)
  ->execute() as $dashboard) {
  if (!strncmp($dashboard->getName(), 'Tail3: ', 7)) {
    echo "Already seeded.\n";
    exit(0);
  }
  $dashboards[$dashboard->getName()] = $dashboard;
}

// One at a time: "added a project", again, then "removed a project".
$mine = $dashboards['Wide: My Reviews'];
tag_dashboard($mine, '+', array('Build Reviewers'), $alice);
tag_dashboard($mine, '+', array('Frontend Reviewers'), $alice);
tag_dashboard($mine, '-', array('Build Reviewers'), $alice);
echo 'tagged '.$mine->getID().' '.$mine->getName()."\n";

// Several at once: "added projects: ..., ...", then "removed projects".
$first = $dashboards['Wide: DifferentialRevisionSearchEngine'];
tag_dashboard(
  $first,
  '+',
  array('dom-core-reviewers', 'permissions-reviewers', 'tabbrowser-reviewers'),
  $alice);
tag_dashboard(
  $first,
  '-',
  array('permissions-reviewers', 'tabbrowser-reviewers'),
  $alice);
echo 'tagged '.$first->getID().' '.$first->getName()."\n";

// Five tags from the creation form (hidden in the timeline): the list
// shows four and "...".
$many = new_dashboard(
  'Tail3: Many Tags',
  array(
    'Build Reviewers',
    'Frontend Reviewers',
    'dom-core-reviewers',
    'permissions-reviewers',
    'tabbrowser-reviewers',
  ),
  $admin);
echo 'dashboard '.$many->getID().' '.$many->getName()."\n";

// A project only its members see: "Restricted Project" for the others.
$restricted = new_dashboard('Tail3: Restricted Tag', array(), $admin);
tag_dashboard(
  $restricted,
  '+',
  array('bmo-core-security-release', 'Build Reviewers'),
  $admin);
echo 'dashboard '.$restricted->getID().' '.$restricted->getName()."\n";

// Saves a builtin `default` form with another name (and view policy), as
// its edit form does.
function save_builtin_form($engine_key, $name, $view_policy, $actor) {
  $config = id(new PhabricatorEditEngineConfigurationQuery())
    ->setViewer($actor)
    ->withEngineKeys(array($engine_key))
    ->withIdentifiers(array('default'))
    ->executeOne();
  $template = new PhabricatorEditEngineConfigurationTransaction();
  $xactions = array(
    id(clone $template)
      ->setTransactionType(PhabricatorEditEngineNameTransaction::TRANSACTIONTYPE)
      ->setNewValue($name),
  );
  if ($view_policy !== null) {
    $xactions[] = id(clone $template)
      ->setTransactionType(PhabricatorTransactions::TYPE_VIEW_POLICY)
      ->setNewValue($view_policy);
  }
  apply(
    new PhabricatorEditEngineConfigurationEditor(),
    $config,
    $xactions,
    $actor);
  echo 'form '.$config->getID().' '.$engine_key.' '.$name."\n";
}

// The portal's tags (its list and view don't show them).
foreach (id(new PhabricatorDashboardPortalQuery())->setViewer($omnipotent)
  ->execute() as $portal) {
  if ($portal->getName() == 'Tail: Team Portal') {
    apply(
      new PhabricatorDashboardPortalEditor(),
      $portal,
      array(
        tag_xaction(
          new PhabricatorDashboardPortalTransaction(),
          '+',
          project_phids(array('dom-core-reviewers'))),
      ),
      $admin);
    echo 'portal '.$portal->getID().' '.$portal->getName()."\n";
  }
}

save_builtin_form('projects.project', 'New Project', null, $admin);
save_builtin_form('diffusion.repository', 'New Repository', 'admin', $admin);
