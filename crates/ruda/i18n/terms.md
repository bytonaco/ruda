# Term list

One fixed translation per GLOSSARY term per locale. `es` is neutral Latin American Spanish (tú); `pt-BR` uses "você". Use these words in every message; change a row only by changing every message that uses it.

| Term | en | es | pt-BR |
|---|---|---|---|
| Peer | Peer | Par | Par |
| Profile | Profile | Perfil | Perfil |
| Fingerprint | Fingerprint | Huella digital | Impressão digital |
| Nickname | Nickname | Apodo | Apelido |
| Room | Room | Sala | Sala |
| Room Owner | Room Owner | Propietario de la Sala | Dono da Sala |
| Member | Member | Miembro | Membro |
| Invite | Invite | Invitación | Convite |
| Known Peer | Known Peer | Par conocido | Par conhecido |
| Share (verb) | Share | Compartir | Compartilhar |
| Share (noun) | Share | Pantalla compartida | Compartilhamento |
| Source | Source | Fuente | Fonte |
| Sharer | Sharer | Quien comparte | Quem compartilha |
| Viewer | Viewer | Espectador | Espectador |
| Quality Preset | Quality Preset | Ajuste de calidad | Predefinição de qualidade |
| Relay | Relay | Relé | Relé |

Workflow: every new string lands in `en/ruda.ftl` first. The maintainer owns `es` and `pt-BR`; a machine draft is fine, a human reviews it before release. A release build fails on any message id or argument that differs from `en` (`RUDA_I18N_STRICT`); a dev build warns and falls back to `en` per message.
