@echo off
del C:\ready.txt 2>nul
msiexec /i %~d0\openssh.msi /qn /norestart
set KEY=C:\ProgramData\ssh\administrators_authorized_keys
mkdir C:\ProgramData\ssh 2>nul
del %KEY% 2>nul
copy /y %~d0\key.pub %KEY%
rem With other rights sshd would not take it.
icacls %KEY% /inheritance:r /grant *S-1-5-32-544:F /grant *S-1-5-18:F || del %KEY%
netsh advfirewall firewall add rule name="ssh" dir=in action=allow protocol=TCP localport=22 profile=any
sc config sshd start= auto
net start sshd
powercfg /change monitor-timeout-ac 0
powercfg /change standby-timeout-ac 0
powercfg /hibernate off
rem Only a machine that can be reached is ready.
if exist %KEY% sc query sshd | find "RUNNING" >nul && echo done > C:\ready.txt
