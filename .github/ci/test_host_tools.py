"""Names and locations of system tools, checked for both kinds of host."""

from pathlib import PureWindowsPath
import unittest
from unittest import mock

import host_tools


class HostToolControls(unittest.TestCase):
    def test_only_windows_tools_have_a_suffix(self):
        for windows, name in ((False, "cargo"), (True, "cargo.exe")):
            with mock.patch.object(host_tools, "WINDOWS", windows):
                self.assertEqual(host_tools.tool_name("cargo"), name)

    @mock.patch.object(host_tools, "WINDOWS", True)
    def test_windows_system_git_cannot_fall_back_to_path_or_an_alias(self):
        expected = r"C:\Program Files\Git\cmd\git.exe"
        with (
            mock.patch.object(host_tools, "Path") as path,
            mock.patch.object(host_tools.shutil, "which") as search,
        ):
            candidate = path.return_value
            candidate.is_file.return_value = False
            self.assertIsNone(host_tools.system_git())
            candidate.is_file.return_value = True
            candidate.resolve.return_value = PureWindowsPath(r"C:\temp\git.exe")
            self.assertIsNone(host_tools.system_git())
            candidate.resolve.return_value = candidate
            candidate.__str__.return_value = expected
            self.assertEqual(host_tools.system_git(), expected)
            path.assert_called_with(expected)
            search.assert_not_called()

    def test_windows_environment_names_only_fixed_system_folders(self):
        self.assertEqual(
            host_tools.windows_environment("home", "proxies"),
            {
                "PATH": r"proxies;C:\Windows\System32;C:\Windows",
                "SYSTEMROOT": r"C:\Windows",
                "WINDIR": r"C:\Windows",
                "USERPROFILE": "home",
            },
        )


if __name__ == "__main__":
    unittest.main()
