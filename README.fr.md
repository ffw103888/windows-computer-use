# Windows Computer Use

<p align="center">
  <a href="README.md">English</a> |
  <a href="README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <strong>Français</strong> |
  <a href="README.de.md">Deutsch</a>
</p>

> **Moteur MCP léger, précis et sobre en contexte pour l'automatisation native du bureau Windows.**  
> Contrôle pur du bureau sans surcoût par défaut — et lorsque vous avez besoin de tutoriels ou de manuels SOP, activez à la demande la capture vidéo humanisée, les captures annotées, la voix off et l'export Word.

[![Python 3.11+](https://img.shields.io/badge/Python-3.11%2B-3776AB?logo=python&logoColor=white)](pyproject.toml)
[![Platform Windows](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows&logoColor=white)](src/win_cu)
[![MCP Ready](https://img.shields.io/badge/Protocol-MCP-10B981)](src/win_cu/mcp_server.py)
[![Tests](https://img.shields.io/badge/Unit%20Tests-23%20Passed-22C55E)](tests/test_core.py)
[![Release](https://img.shields.io/badge/Release-v0.5.0-6366F1)](pyproject.toml)

---

## Démonstration réelle (GeoScene Pro 6.1 + VS Code + Chrome, 100 % GUI sans raccourci script)

Toutes les captures ci-dessous proviennent d'une **exécution 100 % GUI sur trois applications Windows natives** (aucun script caché en arrière-plan : l'agent dessine directement les conduites et vannes sur imagerie satellite, exécute 9 outils de géotraitement dans l'interface, publie le service en accès public, bascule vers VS Code pour coder le client ArcGIS JS 4.30 en direct, puis vérifie la mise en surbrillance de `9 éléments / 4 tronçons` dans Chrome) :

| 1. Tracé de conduites & accrochage de vannes (GeoScene Pro) | 2. Contrôle topologique & réseau de traçage 100 % GUI |
| :---: | :---: |
| ![GeoScene Pro Road Tracing](docs/assets/01_pro_road_tracing.jpg) | ![GeoScene Pro Pure GUI Geoprocessing](docs/assets/02_pro_pure_gui_gp.jpg) |
| **3. Écriture en direct du code ArcGIS JS 4.30 dans VS Code** | **4. Vérification web & surbrillance en direct (155 ms)** |
| ![VS Code Live Coding](docs/assets/03_vscode_live_coding.jpg) | ![Chrome Live Trace Highlight](docs/assets/04_web_trace_result.jpg) |

> Exemple front-end anonymisé, diapositives HTML interactives et script pure-GUI 👉 [`examples/geoscene-trace-demo/`](examples/geoscene-trace-demo/)

---

## Pourquoi ce moteur ? Avantages clés

De nombreuses approches Computer Use envoient une capture plein écran au LLM à chaque clic pour deviner des coordonnées pixel. Sur des logiciels Windows lourds (**GeoScene Pro / ArcGIS Pro, CAO, Office, montage vidéo**), cela sature la fenêtre de contexte en 10 étapes, dérive sous la mise à l'échelle DPI 125 %/150 %, corrompt les caractères Unicode et reste lent.

**`windows-computer-use` traite ces limites au niveau natif de Windows :**

1. **Ancrage hybride sémantique + visuel (sans devinette aveugle de pixels)**
   - **Per-Monitor DPI Aware V2 + anti-dérive des infobulles + espaces de coordonnées explicites (`v0.4.0`)** : supprime les décalages DPI 125 %/150 %, l'offset d'ombre de 7 px et la dérive causée par les infobulles au survol ; propose `space="window"|"desktop"|"px"`, `click_px`/`drag_px` ainsi que `screen_center` et `window_norm_center` sur chaque `TextMatch`.
   - **UI Automation accéléré par cache et adaptatif (`UIAutomationCore.dll`)** : élague les sous-arbres WPF/Electron, capture menus contextuels/popups et **ignore automatiquement les fenêtres GPU sans UIA** après 2 détections nulles (gain de 100–300 ms/étape sur UE/Blender/Unity sans aucun nom codé en dur) tout en conservant les boîtes de dialogue système.
   - **OCR WinRT natif + relance en tuiles (`v0.4.0`) + détection d'icônes sans OpenCV (`v0.5.0`)** : `desktop_find_text`, `desktop_click_text` et `desktop_wait_text` fonctionnent localement avec **zéro token image** (relance 2,5×–3,0× à fort contraste en cas d'échec) ; pour les boutons icônes sans texte (▶/■/`+`), `cua.find_icon` / `cua.click_icon` / `cua.crop_template` exécutent une corrélation ZNCC avec repli automatique `cv2 → numpy → Pillow pur` (~28 ms sur une ROI 400×100, zéro dépendance supplémentaire).
2. **Exécution Python persistante façon DeepSeek (`desktop_run_code`) + primitives `v0.5.0` de fiabilité & vitesse**
   - Expose l'objet `cua` dans un REPL Python persistant (boucles, conditions, attentes d'état, bascule multi-applications), **réduisant 20 allers-retours LLM à 1 seul appel** tout en ne renvoyant via `inspect()` que les textes ou recadrages ROI utiles.
   - **Focus vérifié, fermeture sûre & garde modale zéro-OCR (`v0.5.0`)** : `cua.focus(..., strict=True)` vérifie réellement `GetForegroundWindow() == hwnd` (relance `AttachThreadInput` et signale `covered_by_title`), `cua.close_window()` envoie `WM_CLOSE` avec suivi `IsWindow`, et `cua.handle_modal()` sonde les boîtes modales via Win32 pur en **~1,4 ms (0 OCR / 0 capture sans modale)**.
   - **Capture rapide ~20 ms, attentes de zone locale & souris relative Win32 (`v0.5.0`)** : `cua.observe(include_uia=False, include_ocr="never")` capture 1920×1040 en **~20,6 ms** (~30,1 ms avec export `.jpg`) ; `cua.wait_region_change()` / `cua.wait_region_settle()` remplacent les `sleep()` aveugles sans bruit de barre des tâches ; `cua.mouse_move_rel(dx, dy)` pilote les vues 3D, jeux, CAO et bureaux distants via Win32 `MOUSEEVENTF_MOVE`.
   - Relâche automatiquement en ordre inverse les touches et boutons maintenus en cas d'erreur, avec arrêt d'urgence physique (coin supérieur gauche / `Pause` / `Ctrl+Alt+Shift+Q`).
3. **Saisie Unicode & multilingue fiable** : `SendInput(KEYEVENTF_UNICODE)` + collage par instantané du presse-papiers pour les longs chemins et paramètres accentués ou CJK.
4. **Séparation stricte : contrôle pur par défaut, enregistrement entièrement optionnel**
   - Les appels courants (`desktop_click`, `desktop_type`, `desktop_run_code`) tournent à pleine vitesse avec **zéro capture vidéo, zéro TTS et zéro ralentissement**.
   - Seul l'appel explicite `desktop_demo(action="start", ...)` active le curseur Bézier humanisé, les PNG numérotés à cadre rouge (style StackShot), l'enregistrement ffmpeg `1920×1040@30fps`, le manuel Word (`manual.docx`), les sous-titres ASS/SRT concis sur une ligne et la synthèse vocale optionnelle — chaque sortie disposant de son propre interrupteur booléen (`record_video`, `tts_voice`, `build_docx`, `mux_audio`, `burn_subtitles`).

---

## Performances mesurées (benchmark réel)

Mesuré sur un scénario complet en 3 actes combinant **GeoScene Pro 6.1** (interface WPF dense), **Chrome** et **VS Code** (tracé de 4 conduites + 5 vannes, 5 outils GP de contrôle topologique, 4 outils GP de réseau de traçage et gestion de versions de branche, publication publique, codage live de 30+ lignes sous VS Code et vérification dans le navigateur) :

| Étape / Opération | Durée pure GUI | Remarques |
|---|---:|---|
| `observe()` rapide (`include_uia=False, include_ocr="never"`) | **~20,6 ms** (mém.) / **~30,1 ms** (`.jpg`) | `mss` persistant + encodage paresseux (`1920×1040`) ; `handle_modal()` **~1,4 ms** (0 OCR) |
| Détection d'icône Pillow pur (ROI `400×100`, icône `28×28`) | **~28,0 ms** | Zéro dépendance OpenCV/NumPy ; `compute_frame_mad` **~0,32 ms** |
| Recherche UIA unique / localisation WinRT OCR | **~50 – 350 ms** | Recadrage ROI local, zéro token plein écran |
| Acte 1 : Tracé de 4 conduites + 5 vannes sur imagerie | **80,5 s** | Pauses d'accrochage et curseur humanisé inclus |
| Acte 2 : 9 outils de géotraitement + publication Web publique | **~4 – 6 min** | 3× plus rapide avec saisie directe `clear_first=True` |
| Acte 3 : Codage live VS Code + rechargement & test Chrome | **63,0 s** | Bascule fluide entre fenêtres |
| **Total des opérations bureau pures (3 actes)** | **9 min 12 s** (avec pauses démo)<br>**~6 – 7 min** (rythme standard) | **Comparable à un ingénieur SIG expérimenté à la main**, 100 % reproductible |

> **Test de charge GPU sans UIA (Unreal Engine 5.5)** : également validé de bout en bout sur l'interface sombre Slate d'UE 5.5 (`UIA = 0`) — création 100 % GUI d'une arène FPS 3D jouable (4 Blueprints compilés avec câblage de broches, 14 acteurs physiques, test PIE), dont **la configuration par lot de 14 acteurs (~100 champs numériques) en 69 secondes** via `desktop_run_code`.

---

## Catalogue d'outils MCP (16 outils)

- **Fenêtres & perception** : `desktop_windows`, `desktop_observe` (Set-of-Marks / zoom ROI 1:1 / grille 0..1000 / déduplication par diff d'image)
- **Ancrage sémantique sans image** : `desktop_find_text`, `desktop_click_text`, `desktop_wait_text`
- **Interaction de précision** : `desktop_click`, `desktop_type`, `desktop_hotkey`, `desktop_drag`, `desktop_scroll`, `desktop_batch`, `desktop_wait`, `desktop_clipboard`
- **Orchestration persistante** : `desktop_run_code`, `desktop_reset`
- **Enregistrement démo / SOP optionnel (désactivé par défaut)** : `desktop_demo` (`start` / `step` / `narrate` / `stop` / `status`)

---

## Démarrage rapide

### 1. Installation (Windows 10/11 + Python 3.11+)

```powershell
git clone https://github.com/gongzhang9396-ui/windows-computer-use.git
cd windows-computer-use

python -m venv .venv
.\.venv\Scripts\Activate.ps1

# Moteur de contrôle bureau principal (recommandé au quotidien)
pip install -e .

# Optionnel : export de manuels Word (.docx)
pip install -e ".[demo]"
```

> Pour l'enregistrement vidéo ou le mixage audio optionnels, assurez-vous que `ffmpeg` est présent dans votre `PATH` (ex. `winget install Gyan.FFmpeg`).

### 2. Configuration comme serveur MCP

Inspirez-vous de [`plugin/mcp_config.json`](plugin/mcp_config.json) pour l'enregistrer dans votre client MCP (Antigravity, Claude Desktop, Cursor, etc.) :

```json
{
  "mcpServers": {
    "windows-computer-use": {
      "command": "C:\\path\\to\\windows-computer-use\\.venv\\Scripts\\python.exe",
      "args": ["-m", "win_cu.mcp_server"],
      "env": {
        "PYTHONIOENCODING": "utf-8",
        "PYTHONUTF8": "1"
      }
    }
  }
}
```

### 3. (Optionnel) Identifiants TTS locaux (jamais versionnés)

Uniquement nécessaire si vous activez la voix off ou le clonage vocal dans `desktop_demo` :

- Option A : définir la variable d'environnement `MIMO_API_KEY`
- Option B : créer `%USERPROFILE%\.win_cu_secrets.json` :
  ```json
  {
    "mimo_api_key": "YOUR_API_KEY_HERE",
    "default_voice_ref": "C:\\path\\to\\your_reference_voice.wav"
  }
  ```

### 4. Lancer les tests unitaires

```powershell
python -m unittest discover -s tests -v
```

---

## Arborescence

```text
windows-computer-use/
├── src/win_cu/               # Moteur principal (Win32 DPI / UIA / WinRT OCR / REPL persistant / enregistreur optionnel)
├── plugin/                   # Manifeste plugin Antigravity / MCP, règles et Skill
├── tests/                    # 23 tests unitaires essentiels
├── benchmarks/               # Captures de benchmark 3D GeoScene Pro & aperçus d'annotation
├── docs/assets/              # Captures vitrine anonymisées
├── examples/
│   └── geoscene-trace-demo/  # Exemple anonymisé multi-applications (Trace Network 100 % GUI)
└── pyproject.toml
```

---

## Sécurité et limites

- **Aucune élévation de privilèges** : les fenêtres élevées (UAC / UIPI) retournent `ADMIN_UIPI_BLOCKED` sans jamais contourner l'isolation Windows.
- **Zéro secret dans Git** : aucune clé API, aucun fichier `.sde`, aucun enregistrement vocal personnel ni nom d'hôte interne.
- **Domaine d'excellence** : idéal pour les formulaires, menus, chaînes d'outils, workflows inter-applications et dessins assistés par accrochage (Snapping) ; non conçu pour la retouche artistique libre au pixel près.

---

## Remerciements & Références

Un grand merci à la communauté **[LINUX DO](https://linux.do)** pour ses échanges inspirants autour de l'IA et des outils open source, ainsi qu'aux projets et bibliothèques suivants qui ont guidé la conception de ce moteur :

- **[deepseek-ai/deepseek-harness (`cua-mcp`)](https://github.com/deepseek-ai/deepseek-harness)** : inspiration principale de `desktop_run_code` (REPL Python persistant, projection sélective via `inspect()`, relâchement automatique en ordre inverse des touches maintenues).
- **[orakulzero/agy-computer-use](https://github.com/orakulzero/agy-computer-use)** & **[CursorTouch/Windows-MCP](https://github.com/CursorTouch/Windows-MCP)** : inspiration pour l'ancrage natif Windows UIA + Set-of-Marks et l'intégration MCP légère.
- **[microsoft/UFO](https://github.com/microsoft/UFO)** & **[microsoft/OmniParser](https://github.com/microsoft/OmniParser)** : inspiration pour l'architecture des agents GUI Windows, l'élagage UIA et le repérage visuel sur zones non UIA.
- **[rubenitx/stackshot](https://github.com/rubenitx/stackshot)** : inspiration visuelle pour les captures annotées à cadre rouge et numéros d'étapes du mode tutoriel optionnel.
- **Écosystème open source de base** : [Model Context Protocol (`mcp`)](https://github.com/modelcontextprotocol/python-sdk), [`mss`](https://github.com/BoboTiG/python-mss), [Pillow](https://github.com/python-pillow/Pillow), [`comtypes`](https://github.com/enthought/comtypes), [`pywinrt`](https://github.com/pywinrt/pywinrt), [`python-docx`](https://github.com/python-openxml/python-docx) et [FFmpeg](https://ffmpeg.org/).
