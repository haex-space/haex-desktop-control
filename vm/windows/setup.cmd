@echo off
del C:\ready.txt 2>nul
msiexec /i %~d0\openssh.msi /qn /norestart
mkdir C:\ProgramData\ssh 2>nul
copy /y %~d0\key.pub C:\ProgramData\ssh\administrators_authorized_keys
icacls C:\ProgramData\ssh\administrators_authorized_keys /inheritance:r /grant *S-1-5-32-544:F /grant *S-1-5-18:F
netsh advfirewall firewall add rule name="ssh" dir=in action=allow protocol=TCP localport=22 profile=any
sc config sshd start= auto
net start sshd
powercfg /change monitor-timeout-ac 0
powercfg /change standby-timeout-ac 0
powercfg /hibernate off
rem Only a machine that can be reached is ready.
if exist C:\ProgramData\ssh\administrators_authorized_keys sc query sshd | find "RUNNING" >nul && echo done > C:\ready.txt
