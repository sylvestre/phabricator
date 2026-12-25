<?php
// Seeds the dashboards real users make, for the dashboard census
// (`fallback-sweep.py --dashboards`) and `page-compare.py --viewer-pages
// dashboards`: the dump has none. Query panels of every builtin query of
// the search engines a panel can use and Rust draws the lists of (with and
// without a limit), saved queries of alice's in some of them, text panels,
// a tab panel of revision queries, a dashboard per application holding
// them (bob's), a reviewer's dashboard (alice's), alice's personal home
// menu with her dashboard as its default item, a project menu with a
// dashboard and a link, and alice's favorites with quick-create forms.
// Goes through PHP's editors, with the transactions of the edit engines'
// forms and controllers. Run inside the phabricator container of a copy:
//
//   docker exec -i <php container> php -- < rust/scripts/seed-wide-dashboards.php
//
// Runs once: it stops if a panel named "Wide: ..." exists. Prints the
// panels, dashboards and items it made.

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

function create_xaction($object) {
  return $object->getApplicationTransactionTemplate()
    ->setTransactionType(PhabricatorTransactions::TYPE_CREATE);
}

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

function query_panel($name, $class, $key, $limit, PhabricatorUser $actor) {
  $more = array(
    PhabricatorDashboardQueryPanelApplicationTransaction::TRANSACTIONTYPE =>
      $class,
    PhabricatorDashboardQueryPanelQueryTransaction::TRANSACTIONTYPE => $key,
  );
  if ($limit !== null) {
    $more[PhabricatorDashboardQueryPanelLimitTransaction::TRANSACTIONTYPE] =
      $limit;
  }
  return seed_panel('query', $name, $more, $actor);
}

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
  return $dashboard;
}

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

/** A saved query of `$engine`, as the search form saves it. */
function seed_saved_query($engine_class, array $parameters, $name, $actor) {
  $engine = newv($engine_class, array())->setViewer($actor);
  $saved = id(new PhabricatorSavedQuery())->setEngineClassName($engine_class);
  foreach ($parameters as $key => $value) {
    $saved->setParameter($key, $value);
  }
  $engine->saveQuery($saved);
  $named = id(new PhabricatorNamedQuery())
    ->setUserPHID($actor->getPHID())
    ->setEngineClassName($engine_class)
    ->setQueryKey($saved->getQueryKey())
    ->setQueryName($name)
    ->save();
  return $saved->getQueryKey();
}

$alice = load_user('alice');
$bob = load_user('bob');
$admin = load_user('admin');

$existing = id(new PhabricatorDashboardPanelQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->execute();
foreach ($existing as $panel) {
  if (!strncmp($panel->getName(), 'Wide: ', 6)) {
    echo "Already seeded.\n";
    exit(0);
  }
}

// The engines a panel can use whose lists Rust draws, and their builtin
// queries (`getBuiltinQueryNames()` for a user).
$engines = array(
  'DifferentialRevisionSearchEngine' => array(
    'active', 'action-with-needs-changes', 'action-not-accepted', 'authored',
    'all'),
  'PhabricatorCommitSearchEngine' => array(
    'active', 'authored', 'audited', 'all'),
  'PhabricatorFeedSearchEngine' => array('all', 'projects'),
  'PhabricatorProjectSearchEngine' => array(
    'joined', 'watching', 'active', 'all'),
  'HeraldRuleSearchEngine' => array('authored', 'active', 'all'),
  'PhabricatorPeopleSearchEngine' => array('active', 'all'),
  'PhabricatorRepositorySearchEngine' => array('active', 'all'),
  'HarbormasterBuildSearchEngine' => array(
    'initiated', 'all', 'waiting', 'active', 'completed'),
  'HarbormasterBuildableSearchEngine' => array('all'),
  'HarbormasterBuildPlanSearchEngine' => array('active', 'all'),
  'PhabricatorFlagSearchEngine' => array('all'),
  'PhabricatorNotificationSearchEngine' => array('all', 'unread'),
  'DiffusionRepositoryIdentitySearchEngine' => array('all'),
  'HeraldWebhookSearchEngine' => array('active', 'all'),
  'PhabricatorDashboardPortalSearchEngine' => array('all'),
);

// Alice's saved queries: revisions she reviews, open revisions of a
// repository's project, her commits.
$saved = array(
  'DifferentialRevisionSearchEngine' => array(
    seed_saved_query(
      'DifferentialRevisionSearchEngine',
      array(
        'reviewerPHIDs' => array($alice->getPHID()),
        'statuses' => array('needs-review'),
      ),
      'Waiting on me',
      $alice),
    seed_saved_query(
      'DifferentialRevisionSearchEngine',
      array(
        'authorPHIDs' => array($bob->getPHID()),
        'order' => 'updated',
      ),
      'Bob\'s revisions',
      $alice),
  ),
  'PhabricatorCommitSearchEngine' => array(
    seed_saved_query(
      'PhabricatorCommitSearchEngine',
      array('authorPHIDs' => array($alice->getPHID())),
      'My commits',
      $alice),
  ),
);

$by_engine = array();
foreach ($engines as $class => $keys) {
  foreach ($keys as $key) {
    foreach (array(null, 3) as $limit) {
      $name = "Wide: {$class} {$key}".($limit ? " limit {$limit}" : '');
      $by_engine[$class][] = query_panel($name, $class, $key, $limit, $bob);
    }
  }
}
foreach ($saved as $class => $keys) {
  foreach ($keys as $key) {
    foreach (array(null, 2) as $limit) {
      $name = "Wide: saved {$class}".($limit ? " limit {$limit}" : '');
      $by_engine[$class][] = query_panel($name, $class, $key, $limit, $alice);
    }
  }
}

$text = seed_panel(
  'text',
  'Wide: Read Me',
  array(
    PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE =>
      "= Reviews =\n\nOur **review** policy: see {D1} and [[ /differential/ | ".
      "the queue ]].\n\n| Who | What |\n| --- | --- |\n| `alice` | reviews |\n",
  ),
  $bob);
$tabs = seed_panel(
  'tabs',
  'Wide: Revision Tabs',
  array(
    PhabricatorDashboardTabsPanelTabsTransaction::TRANSACTIONTYPE => array(
      array(
        'name' => 'Active',
        'panelID' => $by_engine['DifferentialRevisionSearchEngine'][0]->getID(),
      ),
      array(
        'name' => 'Authored',
        'panelID' => $by_engine['DifferentialRevisionSearchEngine'][6]->getID(),
      ),
      array('name' => null, 'panelID' => $text->getID()),
    ),
  ),
  $bob);

$dashboards = array();
foreach ($by_engine as $class => $panels) {
  $specs = array();
  foreach ($panels as $index => $panel) {
    $specs[] = array($panel, ($index % 2) ? 'right' : 'left');
  }
  $dashboards[] = seed_dashboard(
    "Wide: {$class}",
    'fa-dashboard',
    'layout-mode-half-and-half',
    $specs,
    ($class == 'PhabricatorCommitSearchEngine' ||
      $class == 'DifferentialRevisionSearchEngine') ? $alice : $bob);
}

$diff = $by_engine['DifferentialRevisionSearchEngine'];
$mine = seed_dashboard(
  'Wide: My Reviews',
  'fa-code',
  'layout-mode-third-and-thirds',
  array(
    array($diff[1], 'left'),
    array($tabs, 'right'),
    array($text, 'right'),
    array($by_engine['PhabricatorFeedSearchEngine'][1], 'left'),
  ),
  $alice);
$dashboards[] = $mine;

// Alice's own home menu: her dashboard, pinned as her home page.
$home = id(new PhabricatorApplicationQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withClasses(array('PhabricatorHomeApplication'))
  ->executeOne();
$item = seed_item(
  $home,
  'dashboard',
  $alice->getPHID(),
  array('dashboardPHID' => $mine->getPHID(), 'name' => 'My Reviews'),
  $alice);
$item->setVisibility(
  PhabricatorProfileMenuItemConfiguration::VISIBILITY_DEFAULT)->save();
$items = array($item);
$items[] = seed_item(
  $home,
  'link',
  $alice->getPHID(),
  array(
    'name' => 'Bugzilla',
    'uri' => 'https://bugzilla.mozilla.org/',
    'icon' => 'link',
    'tooltip' => '',
  ),
  $alice);

// A project menu with a dashboard and a link.
$project = id(new PhabricatorProjectQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withIDs(array(2))
  ->executeOne();
$items[] = seed_item(
  $project,
  'dashboard',
  null,
  array('dashboardPHID' => $dashboards[0]->getPHID(), 'name' => 'Reviews'),
  $admin);
$items[] = seed_item(
  $project,
  'link',
  null,
  array(
    'name' => 'Docs',
    'uri' => 'https://moz-conduit.readthedocs.io/',
    'icon' => 'link',
    'tooltip' => 'Read the docs',
  ),
  $admin);

// Alice's favorites: the quick-create form of revisions.
$favorites = id(new PhabricatorApplicationQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withClasses(array('PhabricatorFavoritesApplication'))
  ->executeOne();
foreach (array('differential.revision') as $engine_key) {
  $items[] = seed_item(
    $favorites,
    'editengine',
    $alice->getPHID(),
    array('formKey' => "{$engine_key}/default", 'name' => ''),
    $alice);
}

// Panels edited after their creation (`wip/dashboards-tail-2`), whose
// timelines show the properties' default titles: a query panel whose
// engine, query and limit change (W83), a text panel's text (W84) and a tab
// panel's tabs (W85), edited by their author (whose edit policy they
// have) in later transactions.
$edited_query = query_panel(
  'Wide: Edited Query',
  'DifferentialRevisionSearchEngine',
  'all',
  null,
  $bob);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $edited_query,
  array(
    xaction(
      $edited_query,
      PhabricatorDashboardQueryPanelApplicationTransaction::TRANSACTIONTYPE,
      'PhabricatorCommitSearchEngine'),
    xaction(
      $edited_query,
      PhabricatorDashboardQueryPanelQueryTransaction::TRANSACTIONTYPE,
      'all'),
    xaction(
      $edited_query,
      PhabricatorDashboardQueryPanelLimitTransaction::TRANSACTIONTYPE,
      4),
  ),
  $bob);
$edited_text = seed_panel(
  'text',
  'Wide: Edited Text',
  array(
    PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE =>
      'Draft.',
  ),
  $bob);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $edited_text,
  array(
    xaction(
      $edited_text,
      PhabricatorDashboardTextPanelTextTransaction::TRANSACTIONTYPE,
      "Reviews happen **daily**."),
  ),
  $bob);
$edited_tabs = seed_panel(
  'tabs',
  'Wide: Edited Tabs',
  array(
    PhabricatorDashboardTabsPanelTabsTransaction::TRANSACTIONTYPE => array(
      array('name' => 'Text', 'panelID' => $edited_text->getID()),
    ),
  ),
  $bob);
apply(
  new PhabricatorDashboardPanelTransactionEditor(),
  $edited_tabs,
  array(
    xaction(
      $edited_tabs,
      PhabricatorDashboardTabsPanelTabsTransaction::TRANSACTIONTYPE,
      array(
        array('name' => 'Read Me', 'panelID' => $edited_text->getID()),
        array('name' => 'Commits', 'panelID' => $edited_query->getID()),
      )),
  ),
  $bob);
echo $edited_query->getMonogram().' '.$edited_query->getName()."\n";
echo $edited_text->getMonogram().' '.$edited_text->getName()."\n";
echo $edited_tabs->getMonogram().' '.$edited_tabs->getName()."\n";

foreach ($by_engine as $panels) {
  foreach ($panels as $panel) {
    echo $panel->getMonogram().' '.$panel->getName()."\n";
  }
}
echo $text->getMonogram().' '.$text->getName()."\n";
echo $tabs->getMonogram().' '.$tabs->getName()."\n";
foreach ($dashboards as $dashboard) {
  echo 'dashboard '.$dashboard->getID().' '.$dashboard->getName()."\n";
}
foreach ($items as $item) {
  echo 'item '.$item->getID().' '.$item->getMenuItemKey()."\n";
}
