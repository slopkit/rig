{ lib, pkgs, ... }:
{
    description = "Python 3, pip, and Poetry.";

    packages = [
      pkgs.python3
      pkgs.poetry
    ];

    sandbox = {
      network.allow = [
        { domain = "pypi.org"; }
        { domain = "files.pythonhosted.org"; }
        { domain = "pythonhosted.org"; }
        { domain = "github.com"; }
        { domain = "*.githubusercontent.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
