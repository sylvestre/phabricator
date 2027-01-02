#!/usr/bin/env python3
"""Tests of page-compare.py's arguments and normalisation:

    python3 rust/scripts/test_page_compare.py
"""

import importlib.util
import os
import tempfile
import contextlib
import io
import shutil
import unittest
import unittest.mock
from unittest import mock

SPEC = importlib.util.spec_from_file_location(
    "page_compare", os.path.join(os.path.dirname(os.path.abspath(__file__)), "page-compare.py"))
page_compare = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(page_compare)


class ColdMarkupListsTest(unittest.TestCase):
    def test_the_cold_markup_lists_are_compared_with_and_without_the_cache(self):
        session, pages = page_compare.phabricator_pages(["--viewer-pages", "cold-markup-1", "s"])
        self.assertEqual(session, "s")
        self.assertIn("/D9116", pages)
        self.assertIn("/typeahead/help/PhabricatorPeopleDatasource/", pages)
        self.assertEqual(page_compare.COLD_MARKUP_LISTS,
                         {"cold-markup-1", "cold-markup-1-anonymous"})

    def test_the_visitors_list_needs_no_session(self):
        session, pages = page_compare.phabricator_pages(
            ["--viewer-pages", "cold-markup-1-anonymous"])
        self.assertEqual(session, page_compare.ANONYMOUS)
        self.assertIn("/D9116?id=9123", pages)

class TagOrder1ListsTest(unittest.TestCase):
    """The tag-order-1 lists give the same result anywhere in the tag order:
    none of their commits is one `seed-feed-tail-4.py` audits (R2's second
    and third, whose pages went to PHP once audited before
    `wip/diffusion-tail-9`)."""

    AUDITED = ("a0b1c2d3e4f5061728394a5b6c7d8e9f00112233",
               "b1c2d3e4f5a6071829304a5b6c7d8e9f00112244")

    def test_the_seed_audits_the_second_and_third_commits(self):
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)),
                               "seed-feed-tail-4.py")) as seed:
            source = seed.read()
        self.assertIn('commit(2), ("accept", True)', source)
        self.assertIn('commit(3),\n            ("concern", True)', source)

    def test_no_audited_commit_is_listed(self):
        session, pages = page_compare.phabricator_pages(["--viewer-pages", "tag-order-1", "s"])
        self.assertEqual(session, "s")
        self.assertIn("/R2:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c", pages)
        _, visitor_pages = page_compare.phabricator_pages(
            ["--viewer-pages", "tag-order-1-anonymous"])
        for page in pages + visitor_pages:
            for commit in self.AUDITED:
                self.assertNotIn(commit, page)


AJAX_SPEC = importlib.util.spec_from_file_location(
    "ajax_compare", os.path.join(os.path.dirname(os.path.abspath(__file__)), "ajax-compare.py"))
ajax_compare = importlib.util.module_from_spec(AJAX_SPEC)
AJAX_SPEC.loader.exec_module(ajax_compare)


class AjaxCompareCopyTest(unittest.TestCase):
    """ajax-compare.py (and ajax-all.sh, which runs it) only runs on a
    parity copy: it stops before any request otherwise."""

    def setUp(self):
        self.directory = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.directory)
        os.makedirs(os.path.join(self.directory, "parity-fab70"))
        with open(os.path.join(self.directory, "parity-fab70", "port"), "w") as port:
            port.write("1170\n")
        patcher = mock.patch.object(ajax_compare, "COPY_PORT_FILE",
                                    os.path.join(self.directory, "parity-{}", "port"))
        patcher.start()
        self.addCleanup(patcher.stop)
        self.copy = {"PARITY_COPY": "fab70", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1170",
                     "PHAB_COMPARE_DB": "fab70-db", "PHAB_COMPARE_PHP": "fab70-php",
                     "PHAB_COMPARE_NGINX": "fab70-nginx", "PHAB_COMPARE_RUST": "fab70-rust"}

    def test_a_copy_passes(self):
        ajax_compare.copy_environment(self.copy)

    def test_the_shared_stack_and_partial_environments_stop(self):
        shared = {"PHAB_COMPARE_PROXY": "http://localhost:1090",
                  "PHAB_COMPARE_DB": "phabricator-phabdb-1"}
        for environ in ({}, shared, dict(shared, PARITY_COPY="fab70"),
                        dict(self.copy, PARITY_COPY="phabricator"),
                        dict(self.copy, PARITY_COPY="fab71"),
                        dict(self.copy, PHAB_COMPARE_PROXY="http://127.0.0.1:1090"),
                        dict(self.copy, PHAB_COMPARE_NGINX="phabricator-phabricator.test-1"),
                        dict(self.copy, PHAB_COMPARE_DB="fab71-db"),
                        {k: v for k, v in self.copy.items() if k != "PHAB_COMPARE_RUST"}):
            with self.subTest(environ=environ), self.assertRaises(SystemExit):
                ajax_compare.copy_environment(environ)

    def test_main_stops_before_any_request_off_a_copy(self):
        with mock.patch.object(ajax_compare.subprocess, "run") as run, \
                mock.patch.dict(os.environ, {"PHAB_COMPARE_PROXY": "http://localhost:1090"},
                                clear=True), \
                mock.patch("sys.argv", ["ajax-compare.py", "session", "/nonexistent.json"]):
            with self.assertRaises(SystemExit):
                ajax_compare.main()
        run.assert_not_called()

    def test_php_requests_ignore_curlrc_and_no_proxy(self):
        done = unittest.mock.Mock(stdout=b"HTTP/1.1 200 OK\r\n\r\nbody")
        with mock.patch.object(ajax_compare.subprocess, "run", return_value=done) as run:
            ajax_compare.php("/x", "a=1", "s")
        self.assertEqual(run.call_args[0][0][:4], ["curl", "-q", "--noproxy", ""])
        with mock.patch.object(ajax_compare.WWP.WP, "sh",
                               return_value=b'name="__csrf__" value="B@x"') as sh:
            ajax_compare.WWP.csrf_token("s", "/D1")
        self.assertEqual(sh.call_args[0][0][:4], ["curl", "-q", "--noproxy", ""])

    def test_parity_all_php_requests_ignore_curlrc_and_no_proxy(self):
        """web-write-parity's post() and write-parity's call() and
        reload_php(), which parity-all runs, too."""
        WWP = ajax_compare.WWP
        page = b"HTTP/1.1 200 OK\r\n\r\n<html></html>"
        for scenario in ({"path": "/x", "method": "GET"},
                         {"path": "/x", "form": {"a": "1"}}):
            with self.subTest(scenario=scenario), \
                    mock.patch.object(WWP.WP, "sh", return_value=page) as sh:
                try:
                    WWP.post("php", scenario, "s", "B@x")
                except Exception:  # what follows the request doesn't matter here
                    pass
            self.assertEqual(sh.call_args_list[0][0][0][:4], ["curl", "-q", "--noproxy", ""])
        WP = WWP.WP
        with mock.patch.object(WP, "sh", return_value=b'{"result":null}') as sh:
            try:
                WP.call("php", {"method": "conduit.ping"}, "api-x")
            except Exception:
                pass
        self.assertEqual(sh.call_args_list[0][0][0][:4], ["curl", "-q", "--noproxy", ""])
        done = unittest.mock.Mock(stdout="200")
        with mock.patch.object(WP, "sh"), mock.patch.object(WP.time, "sleep"), \
                mock.patch.object(WP.subprocess, "run", return_value=done) as run:
            WP.reload_php()
        self.assertEqual(run.call_args[0][0][:4], ["curl", "-q", "--noproxy", ""])

    def test_the_rust_conduit_body_is_curls_without_a_request(self):
        """write-parity's Rust calls: curl --data-urlencode's body, made in
        Python (the same bytes, checked against curl on every write
        corpus), so no request leaves the host."""
        WP = ajax_compare.WWP.WP
        params = {"constraints": {"phids": ["PHID-A", "PHID-B"]}, "n": None,
                  "title": "h\u00e9 ~ & = + / ? # % *!()$,;:@[] \"q\" <b>\n",
                  "__conduit__": {"token": "api-x"}}
        self.assertEqual(
            WP.conduit_body(params),
            "params=%7B%22constraints%22%3A+%7B%22phids%22%3A+%5B%22PHID-A%22%2C+%22PHID-B"
            "%22%5D%7D%2C+%22n%22%3A+null%2C+%22title%22%3A+%22h%5Cu00e9+~+%26+%3D+%2B+%2F"
            "+%3F+%23+%25+%2A%21%28%29%24%2C%3B%3A%40%5B%5D+%5C%22q%5C%22+%3Cb%3E%5Cn%22%2C"
            "+%22__conduit__%22%3A+%7B%22token%22%3A+%22api-x%22%7D%7D"
            "&output=json&__conduit__=1")
        done = unittest.mock.Mock(stdout=b'{"result":null}', stderr=b" 200 ",
                                  returncode=0)
        with mock.patch.object(WP.subprocess, "run", return_value=done) as run:
            try:
                WP.call("rust", {"method": "conduit.ping"}, "api-x")
            except Exception:  # what follows the request doesn't matter here
                pass
        self.assertTrue(all(c[0][0][0] != "curl" for c in run.call_args_list),
                        run.call_args_list)


class CopyDatabaseTest(unittest.TestCase):
    """page-compare changes the markup cache of a parity copy only."""

    def setUp(self):
        self.saved = (os.environ.get("PHAB_COMPARE_DB"), page_compare.PROXY,
                      page_compare.COPY_PORT_FILE, page_compare.subprocess.run,
                      page_compare.fetch_phabricator)
        self.dir = tempfile.mkdtemp()
        os.makedirs(os.path.join(self.dir, "parity-fab65"))
        with open(os.path.join(self.dir, "parity-fab65", "port"), "w") as port:
            port.write("1165\n")
        page_compare.COPY_PORT_FILE = os.path.join(self.dir, "parity-{}", "port")
        page_compare.PROXY = "http://127.0.0.1:1165"
        self.commands = []
        self.rows = []

    def record(self, command, input=None, **_):
        self.commands.append((command, input))
        return unittest.mock.Mock(stdout=self.rows.pop(0) if self.rows else "")

    def tearDown(self):
        (database, page_compare.PROXY, page_compare.COPY_PORT_FILE,
         page_compare.subprocess.run, page_compare.fetch_phabricator) = self.saved
        if database is None:
            os.environ.pop("PHAB_COMPARE_DB", None)
        else:
            os.environ["PHAB_COMPARE_DB"] = database
        shutil.rmtree(self.dir)

    def quietly(self, *args, **kwargs):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            page_compare.compare_phabricator(*args, **kwargs)
        return out.getvalue()

    def test_a_copy_is_its_database_behind_its_own_proxy(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        self.assertEqual(page_compare.copy_database(), "fab65-db")

    def test_anything_else_is_refused(self):
        for database in ("phabricator-phabdb-1", "phabricator_phabdb_1", "0123456789ab",
                         "fab66-db", "", "fab65-db; DROP"):
            os.environ["PHAB_COMPARE_DB"] = database
            self.assertIsNone(page_compare.copy_database(), database)
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.PROXY = "http://localhost:1090"
        self.assertIsNone(page_compare.copy_database())
        with self.assertRaises(SystemExit):
            page_compare.compare_phabricator("s", ["/D1"], cold_lists=True)

    def test_no_command_runs_off_a_copy(self):
        def refuse(*args, **kwargs):
            raise AssertionError(f"ran {args}")
        page_compare.subprocess.run = refuse
        page_compare.fetch_phabricator = lambda path, phsid, rust: (
            200, "page", True if rust else None)
        for database in (None, "phabricator-phabdb-1"):
            if database is None:
                os.environ.pop("PHAB_COMPARE_DB", None)
            else:
                os.environ["PHAB_COMPARE_DB"] = database
            self.assertIsNone(page_compare.markup_cache_keys())
            page_compare.delete_markup_cache_keys({"k@1@x"})
            verdict, _ = page_compare.compare_uncached("/D1", "s", {"k@1@x"})
            self.assertEqual(verdict, "same")
            self.assertIn("same", self.quietly("s", ["/D1"]))

    def test_only_the_keys_given_are_deleted(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.subprocess.run = self.record
        page_compare.delete_markup_cache_keys({"XCMT:PHID-XCMT-b@22@x", "it's@22@x"})
        [(command, sql)] = self.commands
        self.assertEqual(command[:4], ["docker", "exec", "-i", "fab65-db"])
        self.assertEqual(
            sql, "DELETE FROM phabricator_cache.cache_markupcache WHERE cacheKey IN "
                 "('XCMT:PHID-XCMT-b@22@x', 'it\\'s@22@x')")

    def test_a_page_deletes_the_rows_php_wrote_for_it_and_no_other(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.subprocess.run = self.record
        # Before PHP's page: the dump's row and the previous page's (the
        # same second); after it, PHP's new row too.
        self.rows = ["old@22@x\nprevious@22@x\n", "old@22@x\nprevious@22@x\nnew@22@x\n"]
        pages = iter([(200, "php 0_1", None), (200, "rust 0_0", True),  # PHP cold, Rust warm
                      (200, "page", None), (200, "page", True),        # both warm
                      (200, "page", True), (200, "page", None)])       # both cold
        page_compare.fetch_phabricator = lambda path, phsid, rust: next(pages)
        out = self.quietly("s", ["/D9116"])
        deletes = [sql for _, sql in self.commands if sql.startswith("DELETE")]
        self.assertEqual(deletes, ["DELETE FROM phabricator_cache.cache_markupcache "
                                   "WHERE cacheKey IN ('new@22@x')"])
        self.assertIn("same", out)

    def test_a_cold_list_restores_the_cache_it_emptied(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.subprocess.run = self.record
        page_compare.fetch_phabricator = lambda path, phsid, rust: (
            200, "page", True if rust else None)
        self.quietly("s", ["/D1", "/D2"], cold_lists=True)
        sqls = [sql for _, sql in self.commands]
        self.assertEqual(len(sqls), 4)
        self.assertIn("CREATE TABLE phabricator_cache.cache_markupcache_page_compare "
                      "LIKE phabricator_cache.cache_markupcache", sqls[0])
        self.assertEqual(sqls[1:3], ["DELETE FROM phabricator_cache.cache_markupcache"] * 2)
        self.assertIn("INSERT INTO phabricator_cache.cache_markupcache SELECT * FROM "
                      "phabricator_cache.cache_markupcache_page_compare", sqls[3])
        self.assertNotIn("DROP TABLE IF EXISTS", sqls[0])
        self.assertLess(sqls[3].index("COMMIT"), sqls[3].index("DROP TABLE"))

    def test_a_saved_cache_left_by_a_dead_run_is_kept(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"

        def run(command, input=None, **kwargs):
            self.commands.append((command, input))
            if "CREATE TABLE phabricator_cache.cache_markupcache_page_compare" in input:
                raise page_compare.subprocess.CalledProcessError(
                    1, command, stderr="Table 'cache_markupcache_page_compare' already exists")
            return unittest.mock.Mock(stdout="")
        page_compare.subprocess.run = run
        page_compare.fetch_phabricator = lambda path, phsid, rust: (
            200, "page", True if rust else None)
        with self.assertRaises(SystemExit) as raised:
            self.quietly("s", ["/D1"], cold_lists=True)
        self.assertIn("restore it first", str(raised.exception))
        sqls = [sql for _, sql in self.commands]
        self.assertFalse(any("DROP TABLE IF EXISTS phabricator_cache.cache_markupcache_page_compare"
                             in sql for sql in sqls), sqls)
        self.assertFalse(any("DELETE FROM phabricator_cache.cache_markupcache" in sql
                             for sql in sqls), sqls)

    def test_a_run_failing_midway_restores_the_cache(self):
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.subprocess.run = self.record

        def fetch(path, phsid, rust):
            if path == "/D2":
                raise ConnectionError("the proxy went away")
            return 200, "page", True if rust else None
        page_compare.fetch_phabricator = fetch
        with self.assertRaises(ConnectionError):
            self.quietly("s", ["/D1", "/D2", "/D3"], cold_lists=True)
        last = self.commands[-1][1]
        self.assertIn("INSERT INTO phabricator_cache.cache_markupcache SELECT * FROM "
                      "phabricator_cache.cache_markupcache_page_compare", last)

    def test_sigterm_restores_the_cache(self):
        import signal
        os.environ["PHAB_COMPARE_DB"] = "fab65-db"
        page_compare.subprocess.run = self.record

        def fetch(path, phsid, rust):
            os.kill(os.getpid(), signal.SIGTERM)
            return 200, "page", True
        page_compare.fetch_phabricator = fetch
        previous = signal.getsignal(signal.SIGTERM)
        with self.assertRaises(SystemExit):
            self.quietly("s", ["/D1"], cold_lists=True)
        self.assertIn("INSERT INTO phabricator_cache.cache_markupcache SELECT * FROM "
                      "phabricator_cache.cache_markupcache_page_compare", self.commands[-1][1])
        self.assertIs(signal.getsignal(signal.SIGTERM), previous)


class SameStateVerdictTest(unittest.TestCase):
    SAME = (200, "page", 200, "page", True)

    def test_a_page_is_the_same_only_if_both_states_are(self):
        verdict, pair = page_compare.same_state_verdict(self.SAME, self.SAME)
        self.assertEqual(verdict, "same")
        self.assertEqual(pair, (200, "page", 200, "page"))

    def test_a_page_differing_only_without_its_cache_is_different(self):
        cold = (200, "php 0_1", 200, "rust 0_0", True)
        verdict, pair = page_compare.same_state_verdict(cold, self.SAME)
        self.assertEqual(verdict, "DIFFERENT")
        self.assertEqual(pair, (200, "php 0_1", 200, "rust 0_0"))

    def test_a_page_differing_only_with_its_cache_is_different(self):
        warm = (200, "php 0_0", 200, "rust 0_1", True)
        verdict, pair = page_compare.same_state_verdict(self.SAME, warm)
        self.assertEqual(verdict, "DIFFERENT")
        self.assertEqual(pair, (200, "php 0_0", 200, "rust 0_1"))
        verdict, _ = page_compare.same_state_verdict(self.SAME, (200, "p", 404, "p", True))
        self.assertEqual(verdict, "DIFFERENT")

    def test_a_fallback_at_either_state_is_phps_page(self):
        cold = (200, "page", 200, "page", "one-off markup PHP hasn't cached")
        verdict, _ = page_compare.same_state_verdict(cold, self.SAME)
        self.assertEqual(verdict, "(PHP serves it uncached: one-off markup PHP hasn't cached)")
        verdict, _ = page_compare.same_state_verdict(self.SAME, (200, "page", 200, "page", None))
        self.assertEqual(verdict, "(PHP serves it cached)")


class PhabricatorPagesTest(unittest.TestCase):
    def test_the_default_list_is_alices(self):
        session, pages = page_compare.phabricator_pages(["phsid"])
        self.assertEqual(session, "phsid")
        self.assertIs(pages, page_compare.PHABRICATOR_PAGES)
        self.assertIn("/D9112", pages)
        self.assertIn("/differential/", pages)

    def test_a_file_lists_the_pages(self):
        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as urls:
            urls.write("/D1\n\n/D2\n")
        try:
            _, pages = page_compare.phabricator_pages(["phsid", urls.name])
        finally:
            os.unlink(urls.name)
        self.assertEqual(pages, ["/D1", "/D2"])

    def test_other_viewers_check_the_revision_pages(self):
        session, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertEqual(session, "s")
        self.assertIn("/D9112", pages)
        self.assertIn("/D9112?id=9114", pages)
        self.assertNotIn("/differential/", pages)
        self.assertNotIn("/D51", pages)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "alice", "s"])
        self.assertIs(pages, page_compare.PHABRICATOR_PAGES)

    def test_viewers_check_their_own_settings(self):
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertIn("/settings/user/emilio/page/sessions/", pages)
        self.assertNotIn("/settings/user/alice/", pages)
        self.assertIn("/settings/user/alice/page/datetime/", page_compare.PHABRICATOR_PAGES)
        self.assertEqual(page_compare.settings_pages("bob")[0], "/settings/user/bob/")
        self.assertIn("/notification/", pages)
        self.assertIn("/flag/", page_compare.PHABRICATOR_PAGES)

    def test_herald_rules_are_checked(self):
        self.assertIn("/H1", page_compare.PHABRICATOR_PAGES)
        self.assertNotIn("/H16", page_compare.HERALD_RULE_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "valentin", "s"])
        self.assertIn("/H28", pages)

    def test_repository_pages_are_checked(self):
        self.assertIn("/diffusion/2/", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertIn("/source/fabrique-contract/", pages)

    def test_imported_repository_pages_need_the_option(self):
        self.assertNotIn("/diffusion/2/history/master/", page_compare.PHABRICATOR_PAGES)
        session, pages = page_compare.phabricator_pages(["--imported", "s"])
        self.assertEqual(session, "s")
        self.assertIn("/diffusion/2/history/master/", pages)
        self.assertIn("/D9112", pages)
        _, pages = page_compare.phabricator_pages(
            ["--imported", "--viewer-pages", "emilio", "s"])
        self.assertIn("/diffusion/2/history/feature/", pages)
        self.assertIn("/settings/user/emilio/", pages)
        self.assertNotIn("/diffusion/2/history/master/", page_compare.VIEWER_PAGES["emilio"])
        self.assertEqual(len(pages), len(set(pages)))

    def test_file_pages_are_checked(self):
        self.assertIn("/F1", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "valentin", "s"])
        self.assertIn("/F147", pages)

    def test_revision_adjacent_and_story_pages_are_checked(self):
        self.assertIn("/differential/revision/paths/1/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/differential/diff/8/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/p/carol/", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/notification/", pages)
        self.assertIn("/differential/diff/9003/", pages)

    def test_project_descriptions_and_admin_tags_are_checked(self):
        self.assertIn("/project/profile/1/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/p/admin/", page_compare.PHABRICATOR_PAGES)
        self.assertEqual(len(page_compare.PHABRICATOR_PAGES),
                         len(set(page_compare.PHABRICATOR_PAGES)))

    def test_administrators_pages_are_checked(self):
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "admin", "s"])
        self.assertIn("/people/query/approval/", pages)
        self.assertIn("/settings/user/admin/", pages)

    def test_revision_edit_forms_are_checked(self):
        self.assertIn("/differential/revision/edit/1/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/differential/revision/edit/51/", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/differential/revision/edit/", pages)
        self.assertNotIn("/differential/revision/edit/51/", pages)

    def test_standalone_changesets_are_checked(self):
        self.assertIn("/differential/changeset/?ref=8", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertIn("/differential/changeset/?ref=91131", pages)

    def test_transcript_lists_are_checked(self):
        self.assertIn("/herald/transcript/?after=624", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/herald/transcript/", pages)
        self.assertIn("/herald/transcript/723/", pages)
        self.assertIn("/herald/transcript/135/xactions/", pages)

    def test_project_edit_pages_are_checked(self):
        self.assertIn("/project/edit/6/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/project/members/6/add/", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/project/watch/7/", pages)
        self.assertIn("/tag/build_reviewers/", pages)
        self.assertIn("/project/manage/6/", page_compare.PHABRICATOR_PAGES)

    def test_subscriber_lists_are_checked(self):
        self.assertIn("/subscriptions/list/PHID-DREV-edjtusnk22iepdwjfktk/",
                      page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertIn("/subscriptions/list/PHID-DREV-xgj4sqpjetwrk56wkyii/", pages)

    def test_new_changes_are_checked(self):
        self.assertIn("/D51/new/", page_compare.PHABRICATOR_PAGES)
        for name in ("emilio", "valentin", "bob"):
            _, pages = page_compare.phabricator_pages(["--viewer-pages", name, "s"])
            self.assertIn("/D9112/new/", pages)
            self.assertNotIn("/D51/new/", pages)

    def test_harbormaster_pages_are_checked(self):
        self.assertIn("/B1", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/harbormaster/build/1/?l=0", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/harbormaster/unit/view/12/", page_compare.PHABRICATOR_PAGES)
        for name in ("emilio", "valentin", "bob"):
            _, pages = page_compare.phabricator_pages(["--viewer-pages", name, "s"])
            self.assertIn("/B2", pages)
            self.assertIn("/harbormaster/step/view/2/", pages)
            self.assertIn("/harbormaster/plan/1/", pages)

    def test_change_details_are_checked(self):
        self.assertIn("/transactions/detail/PHID-XACT-DREV-eyziyfo52uxfxjs/",
                      page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/transactions/detail/PHID-XACT-DREV-7x3jqc3xgwnijda/", pages)

    def test_flag_dialogs_are_checked(self):
        self.assertIn("/flag/edit/PHID-DREV-paritypublic00/", page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "valentin", "s"])
        self.assertIn("/flag/edit/PHID-USER-smtgbo5evsea6efnaz7m/", pages)

    def test_transaction_subscribers_are_checked(self):
        self.assertIn("/subscriptions/transaction/rem/PHID-XACT-DREV-al7lztvfqzw55hx/",
                      page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "bob", "s"])
        self.assertIn("/subscriptions/transaction/add/PHID-XACT-DREV-pjbvxqe74uacnf3/", pages)

    def test_handle_dialogs_are_checked(self):
        self.assertIn("/search/handle/PHID-USER-smtgbo5evsea6efnaz7m/",
                      page_compare.PHABRICATOR_PAGES)
        _, pages = page_compare.phabricator_pages(["--viewer-pages", "emilio", "s"])
        self.assertIn("/search/handle/PHID-PROJ-fw4ppopw3mj73juscyek/", pages)

    def test_comparisons_are_checked(self):
        self.assertIn("/D9117?vs=9125", page_compare.PHABRICATOR_PAGES)
        for name in ("emilio", "valentin", "bob"):
            self.assertIn("/D9148?vs=9212", page_compare.VIEWER_PAGES[name])

    def test_stack_dialogs_are_checked(self):
        self.assertIn("/search/rel/revision.has-parent/PHID-DREV-pw4eh5zhfr66pkgngvgf/",
                      page_compare.PHABRICATOR_PAGES)
        self.assertIn("/search/rel/revision.has-child/PHID-DREV-edjtusnk22iepdwjfktk/",
                      page_compare.VIEWER_PAGES["bob"])

    def test_harbormaster_lists_are_checked(self):
        self.assertIn("/harbormaster/build/query/completed/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/harbormaster/query/all/", page_compare.VIEWER_PAGES["valentin"])

    def test_feed_stories_are_checked(self):
        self.assertIn("/feed/7709175067316311499/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/feed/6538772384585922754/", page_compare.VIEWER_PAGES["bob"])

    def test_user_revisions_are_checked(self):
        self.assertIn("/people/revisions/87/", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/people/revisions/4/", page_compare.VIEWER_PAGES["emilio"])

    def test_edited_comments_are_checked(self):
        for name in ("alice", "emilio", "valentin", "bob"):
            for page in page_compare.EDITED_COMMENT_PAGES:
                self.assertIn(page, page_compare.VIEWER_PAGES[name], name)

    def test_notebooks_are_checked(self):
        self.assertIn("/F149", page_compare.PHABRICATOR_PAGES)
        self.assertIn("/F153", page_compare.VIEWER_PAGES["bob"])

    def test_survey_pages_are_checked(self):
        for name in ("alice", "emilio", "valentin", "bob"):
            self.assertIn("/herald/webhook/", page_compare.VIEWER_PAGES[name], name)
            self.assertIn("/diffusion/identity/", page_compare.VIEWER_PAGES[name], name)

    def test_unknown_viewers_are_refused(self):
        with self.assertRaises(SystemExit):
            page_compare.phabricator_pages(["--viewer-pages", "nobody", "s"])
        with self.assertRaises(SystemExit):
            page_compare.phabricator_pages(["--viewer-pages", "emilio"])

    def test_every_viewer_list_holds_pages(self):
        for name, pages in page_compare.VIEWER_PAGES.items():
            if callable(pages):
                # Read from the copy's database when asked.
                continue
            self.assertTrue(pages, name)
            self.assertTrue(all(page.startswith("/") for page in pages), name)
            self.assertEqual(len(pages), len(set(pages)), name)

    def test_dashboards_tail_4_pages_are_read_by_name(self):
        rows = {
            "dashboard": "Tail4: Swapped Tags\t31\nTail4: Frontend Team\t32\n"
                         "Tail4: Opened Again\t33\nTail4: Administrators\t34\n",
            "dashboard_panel": "Tail4: Build Team Notes\t90\n",
            "dashboard_portal": "Tail4: Frontend Portal\t5\n",
        }

        def run(command, input, **kwargs):
            table = input.split("phabricator_dashboard.")[1].split()[0]
            return mock.Mock(stdout=rows[table])

        with mock.patch.dict(os.environ, {"PHAB_COMPARE_DB": "db"}), \
                mock.patch.object(page_compare.subprocess, "run", run):
            users = page_compare.dashboards_tail_4_pages()
            visitors = page_compare.VIEWER_PAGES["dashboards-tail-4-anonymous"]()
        self.assertIn("/dashboard/view/32/", users)
        self.assertIn("/dashboard/edit/32/", users)
        self.assertIn("/W90", users)
        self.assertIn("/portal/view/5/view/manage/", users)
        self.assertIn("/portal/edit/5/", users)
        self.assertIn("/dashboard/view/34/", visitors)
        self.assertFalse([page for page in visitors if "/edit/" in page])
        self.assertEqual(len(users), len(set(users)))

    def test_responses_split_on_crlf_as_bytes(self):
        raw = (b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 421 Misdirected\r\n"
               b"X-Phab-Style: phabricator\r\n\r\n<p>a\r\nb \xc3\xa9</p>")
        status, head, body = page_compare.split_response(raw)
        self.assertEqual(status, "421")
        self.assertIn("X-Phab-Style: phabricator", head)
        self.assertEqual(body, "<p>a\r\nb \u00e9</p>")
        self.assertEqual(page_compare.split_response(b"")[0], "?")

    def test_the_brand_is_replaced(self):
        page = ('<a class="phabricator-main-menu-brand" href="/"><span>Fabrique</span></a>'
                '<a href="/">x</a>')
        self.assertEqual(page_compare.BRAND.sub("BRAND", page, count=1),
                         'BRAND<a href="/">x</a>')


class DiffusionTail9ListsTest(unittest.TestCase):
    """The diffusion-tail-9 lists: the commits `seed-feed-tail-4.py` and
    `seed-diffusion-tail-9.py` audit, and the commit lists; visitors get
    no bucket a user's query needs."""

    def test_the_lists(self):
        session, pages = page_compare.phabricator_pages(
            ["--viewer-pages", "diffusion-tail-9", "s"])
        self.assertEqual(session, "s")
        for commit in TagOrder1ListsTest.AUDITED:
            self.assertIn(f"/R2:{commit}", pages)
            self.assertIn(f"/diffusion/2/commit/{commit}/", pages)
        self.assertIn("/diffusion/commit/query/audited/", pages)
        session, visitor_pages = page_compare.phabricator_pages(
            ["--viewer-pages", "diffusion-tail-9-anonymous"])
        self.assertEqual(session, page_compare.ANONYMOUS)
        self.assertEqual(visitor_pages[-1], "/diffusion/commit/query/all/")
        for page in ("/diffusion/commit/query/active/", "/diffusion/commit/query/authored/",
                     "/diffusion/commit/query/audited/"):
            self.assertNotIn(page, visitor_pages)


class SeedDiffusionTail9Test(unittest.TestCase):
    """`seed-diffusion-tail-9.py` writes only through a parity copy's proxy,
    and reads only the copy's database."""

    def load(self):
        spec = importlib.util.spec_from_file_location(
            "seed_diffusion_tail_9",
            os.path.join(os.path.dirname(os.path.abspath(__file__)), "seed-diffusion-tail-9.py"))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_main(self, environ, port="1170"):
        seed = self.load()
        real_open = open

        def fake_open(path, *args, **kwargs):
            if path == "/tmp/parity-fab70/port":
                return io.StringIO(port + "\n")
            if path.startswith("/tmp/parity-"):
                raise FileNotFoundError(path)
            return real_open(path, *args, **kwargs)

        def fake_run(argv, **kwargs):
            answer = mock.Mock()
            answer.stdout = "0\n" if argv[0] == "docker" else '{"result": {"transactions": []}}'
            return answer

        environ = dict(environ, PARITY_ADMIN_TOKEN="api-a", PARITY_ALICE_TOKEN="api-b")
        with mock.patch.dict(os.environ, environ, clear=True), \
                mock.patch("builtins.open", fake_open), \
                mock.patch("builtins.print"), \
                mock.patch.object(seed.time, "sleep"), \
                mock.patch.object(seed.subprocess, "run", side_effect=fake_run) as run:
            try:
                seed.main()
            except SystemExit:
                return run, True
        return run, False

    def test_it_stops_before_any_request_off_a_copy(self):
        for environ in ({"PHAB_COMPARE_PROXY": "http://127.0.0.1:1170",
                         "PHAB_COMPARE_DB": "fab70-db"},
                        {"PARITY_COPY": "fab70", "PHAB_COMPARE_PROXY": "http://127.0.0.1:80",
                         "PHAB_COMPARE_DB": "fab70-db"},
                        {"PARITY_COPY": "fab70", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1170",
                         "PHAB_COMPARE_DB": "phabricator-phabdb-1"},
                        {"PARITY_COPY": "fab70", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1170"},
                        {"PARITY_COPY": "fab71", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1170",
                         "PHAB_COMPARE_DB": "fab71-db"}):
            run, stopped = self.run_main(environ)
            self.assertTrue(stopped, environ)
            run.assert_not_called()

    def test_it_edits_through_the_copy_proxy(self):
        run, stopped = self.run_main(
            {"PARITY_COPY": "fab70", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1170",
             "PHAB_COMPARE_DB": "fab70-db"})
        self.assertFalse(stopped)
        calls = [call[0][0] for call in run.call_args_list]
        self.assertEqual(len(calls), 6)
        for argv in calls[:5]:
            self.assertEqual(argv[:7], ["curl", "-q", "--noproxy", "", "-s", "-x",
                                        "http://127.0.0.1:1170"])
            self.assertIn("X-Phab-Skip-Rust: 1", argv)
        self.assertEqual(calls[5][:4], ["docker", "exec", "-i", "fab70-db"])


class SeedDiffusionTail8Test(unittest.TestCase):
    """`seed-diffusion-tail-8.py` writes only through a parity copy's proxy."""

    def load(self):
        spec = importlib.util.spec_from_file_location(
            "seed_diffusion_tail_8",
            os.path.join(os.path.dirname(os.path.abspath(__file__)), "seed-diffusion-tail-8.py"))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_main(self, environ, port="1165"):
        seed = self.load()
        real_open = open

        def fake_open(path, *args, **kwargs):
            if path == "/tmp/parity-fab65/port":
                return io.StringIO(port + "\n")
            if path.startswith("/tmp/parity-"):
                raise FileNotFoundError(path)
            return real_open(path, *args, **kwargs)

        environ = dict(environ, PARITY_ADMIN_TOKEN="api-a", PARITY_ALICE_TOKEN="api-b")
        with mock.patch.dict(os.environ, environ, clear=True), \
                mock.patch("builtins.open", fake_open), \
                mock.patch("builtins.print"), \
                mock.patch.object(seed.subprocess, "run") as run:
            run.return_value.stdout = '{"result": {"transactions": []}}'
            try:
                seed.main()
            except SystemExit:
                return run, True
        return run, False

    def test_it_stops_before_any_request_off_a_copy(self):
        for environ in ({"PHAB_COMPARE_PROXY": "http://127.0.0.1:1165"},
                        {"PARITY_COPY": "fab65", "PHAB_COMPARE_PROXY": "http://127.0.0.1:80"},
                        {"PARITY_COPY": "fab66", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1165"},
                        {"PARITY_COPY": "../x", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1165"},
                        {"PARITY_COPY": "fab65"}):
            run, stopped = self.run_main(environ)
            self.assertTrue(stopped, environ)
            run.assert_not_called()

    def test_it_edits_through_the_copy_proxy(self):
        run, stopped = self.run_main(
            {"PARITY_COPY": "fab65", "PHAB_COMPARE_PROXY": "http://127.0.0.1:1165"})
        self.assertFalse(stopped)
        self.assertEqual(run.call_count, 6)
        for call in run.call_args_list:
            self.assertEqual(call[0][0][:7], ["curl", "-q", "--noproxy", "", "-s", "-x",
                                              "http://127.0.0.1:1165"])


def load_script(name, filename):
    """Another script of this directory, as a module (its `main()` not run)."""
    spec = importlib.util.spec_from_file_location(
        name, os.path.join(os.path.dirname(os.path.abspath(__file__)), filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FilesTail5ScriptsTest(unittest.TestCase):
    """`wip/files-tail-5`'s security review: the scripts which have PHP or
    MySQL write check the parity copy before anything."""

    def test_thumbnails_refuse_a_copy_database_without_its_proxy(self):
        sweep = load_script("fallback_sweep", "fallback-sweep.py")
        calls = []
        with mock.patch.object(sweep.subprocess, "run",
                               side_effect=lambda *a, **k: calls.append(a)), \
                mock.patch.object(sweep, "DB", "fab65-db"), \
                mock.patch.object(sweep, "PROXY", "http://localhost:1090"), \
                mock.patch.dict(os.environ, {"PARITY_COPY": "fab65"}, clear=False):
            with self.assertRaises(SystemExit):
                sweep.php_thumbnails()
        self.assertEqual(calls, [])

    def test_thumbnails_refuse_without_a_parity_copy(self):
        sweep = load_script("fallback_sweep", "fallback-sweep.py")
        calls = []
        environ = {key: value for key, value in os.environ.items() if key != "PARITY_COPY"}
        with mock.patch.object(sweep.subprocess, "run",
                               side_effect=lambda *a, **k: calls.append(a)), \
                mock.patch.object(sweep, "DB", "fab65-db"), \
                mock.patch.dict(os.environ, environ, clear=True):
            with self.assertRaises(SystemExit):
                sweep.php_thumbnails()
        self.assertEqual(calls, [])

    def run_sweep(self, sweep, argv, environ):
        calls = []
        with mock.patch.object(sweep.subprocess, "run",
                               side_effect=lambda *a, **k: calls.append(a)), \
                mock.patch.object(sweep.sys, "argv", ["fallback-sweep.py", *argv]), \
                mock.patch.dict(os.environ, environ, clear=True):
            with self.assertRaises(SystemExit):
                sweep.main()
        return calls

    def test_files_thumbnails_refuse_before_sessions_without_a_copy(self):
        sweep = load_script("fallback_sweep", "fallback-sweep.py")
        self.assertEqual(self.run_sweep(sweep, ["--files", "--thumbnails"], {}), [])

    def with_port_file(self, copy, port):
        path = f"/tmp/parity-{copy}/port"
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(port)
        self.addCleanup(shutil.rmtree, os.path.dirname(path))

    def test_parity_copy_checks_the_php_container(self):
        sweep = load_script("fallback_sweep", "fallback-sweep.py")
        self.with_port_file("fab999", "1999")
        environ = {"PARITY_COPY": "fab999"}
        proxy = "http://127.0.0.1:1999"
        self.assertEqual(sweep.parity_copy(environ, proxy, "fab999-db", "fab999-php"), "fab999")
        with self.assertRaises(SystemExit):
            sweep.parity_copy(environ, proxy, "fab999-db", "phabricator-phabricator-1")
        with self.assertRaises(SystemExit):
            sweep.parity_copy(environ, "http://localhost:1090", "fab999-db", "fab999-php")
        with mock.patch.object(sweep, "PROXY", proxy), \
                mock.patch.object(sweep, "DB", "fab999-db"), \
                mock.patch.object(sweep, "PHP", "phabricator-phabricator-1"):
            self.assertEqual(self.run_sweep(sweep, ["--files", "--thumbnails"], environ), [])

    def test_the_files_seed_writes_in_one_transaction(self):
        seed = load_script("seed_files_tail_5", "seed-files-tail-5.py")
        sent = []

        def mysql(database, sql):
            sent.append(sql)
            if "storageHandle" in sql:
                return "12\tabc\t99"
            return "0"
        with mock.patch.object(seed, "copy_database", return_value="fab65-db"), \
                mock.patch.object(seed, "mysql", side_effect=mysql):
            seed.main()
        writes = [sql for sql in sent if "INSERT" in sql]
        self.assertEqual(len(writes), 1)
        self.assertTrue(writes[0].startswith("SET autocommit = 0;\nSTART TRANSACTION;\n"))
        self.assertTrue(writes[0].endswith("\nCOMMIT;"))

    def test_the_files_seed_writes_nothing_over_existing_blobs(self):
        seed = load_script("seed_files_tail_5", "seed-files-tail-5.py")
        sent = []

        def mysql(database, sql):
            sent.append(sql)
            return "1" if "file_storageblob" in sql and "COUNT" in sql else "0"
        with mock.patch.object(seed, "copy_database", return_value="fab65-db"), \
                mock.patch.object(seed, "mysql", side_effect=mysql):
            with self.assertRaises(SystemExit):
                seed.main()
        self.assertFalse([sql for sql in sent if "INSERT" in sql], sent)


if __name__ == "__main__":
    unittest.main()
