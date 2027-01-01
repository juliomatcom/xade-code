// Entry of the /remote/ phone page. It mounts like every other page, so the URL's locale
// (`/es/remote/`) picks the language and a saved choice redirects an unprefixed visit to it; the
// pairing offer in the hash rides along.
import { mount } from "../i18n/mount";
import App from "./App.tsx";
import "../index.css";
import "./styles.css";
import { startTheme } from "./theme.ts";
import { startInstall } from "./install.ts";

startTheme();
startInstall();

void mount(<App />);
