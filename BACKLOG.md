# Backlog

One entry per item, with a value label (Common, Uncommon, Rare, Epic, Legendary) and an area.

## Range

### Neutral Windows computer names on the desktops (Uncommon)

The desktop VMs are slots now (`ludius-desk01`, `ludius-desk02`; users map to them through `range-vms.yml`), but
Windows still carries the first personas' computer names, `WS-ABERG01` and `WS-LNORD01`, set by
`provision-persona.py` (`computer = f"WS-{persona.upper()}01"`) and defaulted in `infra/hyperv/new-vm.ps1`. After a
company activation a new person signs in to a machine named after someone else.

- Rename to a slot name (e.g. `WS-DESK01`): `Rename-Computer -DomainCredential ... -Restart` over QGA, so the Samba AD
  computer object and its DNS record follow; check the observer and the SSO/chat client certificate afterwards.
- Make provisioning name new desktops by slot, not by persona (`lab-infra.py desktop add` already names VMs
  `ludius-deskNN`).
- Needs a reboot of each desktop; do it with no run active.

### EWS service account in the srv01 role (Rare)

The controller reads mail over EWS as `ludiussvc@corp.ludius.test` (`LUDIUS_EWS_USER`, password in
`$LAB/certs/ews-password`), impersonating each mailbox. On the live srv01 that account was created by hand: the srv01
role (`infra/ansible/roles/srv01/tasks/grommunio.yml`) never creates it or sets its password, so on a freshly built
range every outcome check and the warp pre-flight `ludius mail check` read "inbox unreadable" (warp exit 1).

- Create the `ews_user` mailbox (active, not a narrative person) with a generated password stored on the controller,
  like `range-adopt.yml`'s `ews_account`, before the per-person mailbox task.
- The per-person task already grants it store owner on every mailbox when it exists (needed for impersonation;
  delegate rights give E-3243). Keep the account out of the GAL/address book so personas never pick it.
- Assert at the end of the role: one `mail check` read per desktop user succeeds.
