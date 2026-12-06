<?php
// Seeds dashboards, panels, portals and profile menu items to compare the
// Rust dashboard pages with: a text panel, query panels (revisions, and
// the people and repositories, created last), a tab panel with
// both, a panel only alice sees, an archived panel, alice's dashboards
// (one with these panels, one with the text panel, an archived one), a
// portal showing the second, and items showing a dashboard in the home
// menu (a global one: alice's own would become her home page), in project
// 1's menu and in alice's favorites. Goes through PHP's
// editors, with the transactions of the edit engines' forms and
// controllers. Run inside the
// phabricator container of a copy of the development stack:
//
//   docker exec -i <php container> php -- < rust/scripts/seed-dev-dashboards.php
//
// Runs once: it stops if alice already has a dashboard.

require_once '/app/phabricator/scripts/init/init-script.php';

function load_user($username) {
  $user = id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withUsernames(array($username))
    ->needUserSettings(true)
    ->executeOne();
  if (!$user) {
    throw new Exception("No user \"{$username}\".");
  }
  return $user;
}

function content_source() {
  return PhabricatorContentSource::newForSource(
    PhabricatorWebContentSource::SOURCECONST);
}

function apply($editor, $object, array $xactions, PhabricatorUser $actor) {
  $editor
    ->setActor($actor)
    ->setContentSource(content_source())
    ->setContinueOnNoEffect(true)
    ->setContinueOnMissingFields(true)
    ->applyTransactions($object, $xactions);
  return $object;
}

function xaction($object, $type, $value) {
  return $object->getApplicationTransactionTemplate()
    ->setTransactionType($type)
    ->setNewValue($value);
}

/** The transaction the edit engines start a creation with. */
function create_xaction($object) {
  return $object->getApplicationTransactionTemplate()
    ->setTransactionType(PhabricatorTransactions::TYPE_CREATE);
}

/** A panel of `$type`, as the panel edit form creates it. */
function seed_panel($type, $name, array $more, PhabricatorUser $actor) {
  $panel = PhabricatorDashboardPanel::initializeNewPanel($actor)
    ->setPanelType($type);
  $xactions = array(
    create_xaction($panel),
    xaction(
      $panel,
      PhabricatorDashboardPanelNameTransaction::TRANSACTIONTYPE,
      $name),
  );
  foreach ($more as $xaction_type => $value) {
    $xactions[] = xaction($panel, $xaction_type, $value);
  }
  return apply(
    new PhabricatorDashboardPanelTransactionEditor(),
    $panel,
    $xactions,
    $actor);
}

/** A dashboard with `$panels`, as the dashboard forms create it. */
function seed_dashboard($name, $icon, $layout, array $panels, $actor) {
  $dashboard = PhabricatorDashboard::initializeNewDashboard($actor);
  apply(
    new PhabricatorDashboardTransactionEditor(),
    $dashboard,
    array(
      create_xaction($dashboard),
      xaction(
        $dashboard,
        PhabricatorDashboardNameTransaction::TRANSACTIONTYPE,
        $name),
      xaction(
        $dashboard,
        PhabricatorDashboardIconTransaction::TRANSACTIONTYPE,
        $icon),
      xaction(
        $dashboard,
        PhabricatorDashboardLayoutTransaction::TRANSACTIONTYPE,
        $layout),
    ),
    $actor);
  if ($panels) {
    // `PhabricatorDashboardAdjustController` adds them one at a time.
    foreach ($panels as $spec) {
      list($panel, $column) = $spec;
      $refs = clone $dashboard->getPanelRefList();
      $refs->newPanelRef($panel, $column);
      apply(
        new PhabricatorDashboardTransactionEditor(),
        $dashboard,
        array(
          xaction(
            $dashboard,
            PhabricatorDashboardPanelsTransaction::TRANSACTIONTYPE,
            $refs->toDictionary()),
        ),
        $actor);
    }
  }
  return $dashboard;
}

/** A menu item of `$profile`, as the item forms create it. */
function seed_item($profile, $item_key, $custom_phid, array $properties, $actor) {
  $items = PhabricatorProfileMenuItem::getAllMenuItems();
  $config = PhabricatorProfileMenuItemConfiguration::initializeNewItem(
    $profile,
    $items[$item_key],
    $custom_phid);
  $type = PhabricatorProfileMenuItemConfigurationTransaction::TYPE_PROPERTY;
  $xactions = array(
    id(new PhabricatorProfileMenuItemConfigurationTransaction())
      ->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
  );
  foreach ($properties as $key => $value) {
    $xactions[] = id(new PhabricatorProfileMenuItemConfigurationTransaction())
      ->setTransactionType($type)
      ->setMetadataValue('property.key', $key)
      ->setNewValue($value);
  }
  return apply(new PhabricatorProfileMenuEditor(), $config, $xactions, $actor);
}

$alice = load_user('alice');
$admin = load_user('admin');

$existing = id(new PhabricatorDashboardQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withAuthorPHIDs(array($alice->getPHID()))
  ->execute();
if ($existing) {
  echo "Already seeded.\n";
  exit(0);
}

$text = seed_panel(
  'text',
  'Review Notes',
  array(
    PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE =>
      "Reviews **first**, then {D1}.\n\n- one\n- two\n\nSee @bob.",
  ),
  $alice);
$query = seed_panel(
  'query',
  'Active Revisions',
  array(
    PhabricatorDashboardQueryPanelApplicationTransaction::TRANSACTIONTYPE =>
      'DifferentialRevisionSearchEngine',
    PhabricatorDashboardQueryPanelQueryTransaction::TRANSACTIONTYPE =>
      'active',
  ),
  $alice);
$tabs = seed_panel(
  'tabs',
  'Tabbed Panels',
  array(
    PhabricatorDashboardTabsPanelTabsTransaction::TRANSACTIONTYPE => array(
      array('name' => null, 'panelID' => $text->getID()),
      array('name' => 'Revisions', 'panelID' => $query->getID()),
    ),
  ),
  $alice);
$secret = seed_panel(
  'text',
  'Alice Only',
  array(
    PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE =>
      'Only alice sees this.',
  ),
  $alice);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $secret,
  array(
    xaction(
      $secret,
      PhabricatorTransactions::TYPE_VIEW_POLICY,
      $alice->getPHID()),
  ),
  $alice);
$archived = seed_panel(
  'text',
  'Old Notes',
  array(
    PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE => 'Old.',
  ),
  $alice);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $archived,
  array(
    xaction(
      $archived,
      PhabricatorDashboardPanelStatusTransaction::TRANSACTIONTYPE,
      1),
  ),
  $alice);

$dashboard = seed_dashboard(
  'Alice Dashboard',
  'fa-dashboard',
  'layout-mode-half-and-half',
  array(
    array($text, 'left'),
    array($tabs, 'left'),
    array($secret, 'right'),
  ),
  $alice);
$text_only = seed_dashboard(
  'Notes Only',
  'fa-book',
  'layout-mode-full',
  array(array($text, null)),
  $alice);
$old = seed_dashboard('Old Dashboard', 'fa-archive', 'layout-mode-full', array(), $alice);
apply(
  new PhabricatorDashboardTransactionEditor(),
  $old,
  array(
    xaction(
      $old,
      PhabricatorDashboardStatusTransaction::TRANSACTIONTYPE,
      PhabricatorDashboard::STATUS_ARCHIVED),
  ),
  $alice);

$portal = PhabricatorDashboardPortal::initializeNewPortal();
apply(
  new PhabricatorDashboardPortalEditor(),
  $portal,
  array(
    create_xaction($portal),
    xaction(
      $portal,
      PhabricatorDashboardPortalNameTransaction::TRANSACTIONTYPE,
      'Team Portal'),
  ),
  $alice);
seed_item(
  $portal,
  'dashboard',
  null,
  array('dashboardPHID' => $text_only->getPHID(), 'name' => 'Notes'),
  $alice);

$home = id(new PhabricatorApplicationQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withClasses(array('PhabricatorHomeApplication'))
  ->executeOne();
seed_item(
  $home,
  'dashboard',
  null,
  array('dashboardPHID' => $text_only->getPHID(), 'name' => ''),
  $admin);

$project = id(new PhabricatorProjectQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withIDs(array(1))
  ->executeOne();
seed_item(
  $project,
  'dashboard',
  null,
  array('dashboardPHID' => $text_only->getPHID(), 'name' => 'Project Notes'),
  $admin);

$favorites = id(new PhabricatorApplicationQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withClasses(array('PhabricatorFavoritesApplication'))
  ->executeOne();
seed_item(
  $favorites,
  'dashboard',
  $alice->getPHID(),
  array('dashboardPHID' => $dashboard->getPHID(), 'name' => ''),
  $alice);

// Query panels of other engines than revisions': the people and the
// repositories (W6 and W7).
$people = seed_panel(
  'query',
  'People',
  array(
    PhabricatorDashboardQueryPanelApplicationTransaction::TRANSACTIONTYPE =>
      'PhabricatorPeopleSearchEngine',
    PhabricatorDashboardQueryPanelQueryTransaction::TRANSACTIONTYPE =>
      'active',
  ),
  $alice);
$repositories = seed_panel(
  'query',
  'Repositories',
  array(
    PhabricatorDashboardQueryPanelApplicationTransaction::TRANSACTIONTYPE =>
      'PhabricatorRepositorySearchEngine',
    PhabricatorDashboardQueryPanelQueryTransaction::TRANSACTIONTYPE =>
      'all',
  ),
  $alice);

foreach (
  array($text, $query, $tabs, $secret, $archived, $people, $repositories)
  as $panel) {
  echo $panel->getMonogram().' '.$panel->getName()."\n";
}
foreach (array($dashboard, $text_only, $old) as $object) {
  echo 'dashboard '.$object->getID().' '.$object->getName()."\n";
}
echo 'portal '.$portal->getID()."\n";
