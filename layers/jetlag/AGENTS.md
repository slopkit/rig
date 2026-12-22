# jetlag
`jetlag` shifts the clock that running processes see, without restarting them; `jetlag --help` lists operations and Targets. Without root or `CAP_SYS_PTRACE` it changes only processes it started (`jetlag run`) and their descendants, so start a process you will shift through `jetlag run`.
