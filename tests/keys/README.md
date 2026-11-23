Fixtures for `tests/ssh.rs`. Both keys were generated locally with `ssh-keygen`,
are not used anywhere else, and grant no access: they exist only so the in-process
russh server can present a host key and accept a publickey login.
