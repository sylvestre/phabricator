<?php
// Seeds what `wip/dashboards-tail-2`'s second pass checks, after
// `seed-wide-dashboards.php`: a portal (with the install's most open
// policy, "public" on a public install) whose menu holds two of its
// dashboards ("Wide: DifferentialRevisionSearchEngine", the first, as the
// portal's default item, and "Wide: My Reviews"), a link and a label.
// Goes through PHP's editors, as the portal and menu item forms do. Run
// inside the phabricator container of a copy, after
// `seed-wide-dashboards.php`:
//
//   docker exec -i <php container> php -- < rust/scripts/seed-dashboards-tail-2.php
//
// Runs once: it stops if a portal named "Tail: ..." exists. Prints the
// portal and the items it made.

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

function seed_item($profile, $item_key, array $properties, $actor) {
  $items = PhabricatorProfileMenuItem::getAllMenuItems();
  $config = PhabricatorProfileMenuItemConfiguration::initializeNewItem(
    $profile,
    $items[$item_key],
    null);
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

$admin = load_user('admin');
$omnipotent = PhabricatorUser::getOmnipotentUser();

foreach (id(new PhabricatorDashboardPortalQuery())->setViewer($omnipotent)
  ->execute() as $portal) {
  if (!strncmp($portal->getName(), 'Tail: ', 6)) {
    echo "Already seeded.\n";
    exit(0);
  }
}

$dashboards = array();
foreach (id(new PhabricatorDashboardQuery())->setViewer($omnipotent)
  ->execute() as $dashboard) {
  $dashboards[$dashboard->getName()] = $dashboard;
}
$first = $dashboards['Wide: DifferentialRevisionSearchEngine'];
$mine = $dashboards['Wide: My Reviews'];

$portal = PhabricatorDashboardPortal::initializeNewPortal();
apply(
  new PhabricatorDashboardPortalEditor(),
  $portal,
  array(
    id(new PhabricatorDashboardPortalTransaction())
      ->setTransactionType(PhabricatorTransactions::TYPE_CREATE),
    id(new PhabricatorDashboardPortalTransaction())
      ->setTransactionType(
        PhabricatorDashboardPortalNameTransaction::TRANSACTIONTYPE)
      ->setNewValue('Tail: Team Portal'),
  ),
  $admin);

$items = array();
$items[] = seed_item(
  $portal,
  'dashboard',
  array('dashboardPHID' => $first->getPHID(), 'name' => 'Revisions'),
  $admin);
$items[0]->setVisibility(
  PhabricatorProfileMenuItemConfiguration::VISIBILITY_DEFAULT)->save();
$items[] = seed_item(
  $portal,
  'dashboard',
  array('dashboardPHID' => $mine->getPHID(), 'name' => ''),
  $admin);
$items[] = seed_item($portal, 'label', array('name' => 'Elsewhere'), $admin);
$items[] = seed_item(
  $portal,
  'link',
  array(
    'name' => 'Docs',
    'uri' => 'https://moz-conduit.readthedocs.io/',
    'icon' => 'link',
    'tooltip' => 'Read the docs',
  ),
  $admin);

echo 'portal '.$portal->getID().' '.$portal->getName()."\n";
foreach ($items as $item) {
  echo 'item '.$item->getID().' '.$item->getMenuItemKey()."\n";
}
