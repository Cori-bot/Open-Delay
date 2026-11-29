import React from 'react';
import ReactDOM from 'react-dom/client';
import { App } from './App';
import { OverlayPage } from './OverlayRenderer';
import { ErrorBoundary } from './ErrorBoundary';
import { DockView } from './components/DockView';
import './studio.css';
import './support.css';
import './overlay.css';
import '@fontsource-variable/geist';
const root = document.getElementById('root');
// Keep the OBS document transparent even if its renderer unmounts on an error.
if (location.pathname === '/overlay') document.documentElement.classList.add('overlay-document');
if (!root) throw new Error('Open-Delay root element is missing');
// OBS dock: `/dock` (or `/dock/`). Docks added by older builds point at `/?page=dashboard`; inside
// OBS (which injects `window.obsstudio`) the dashboard address gets the dock view too, unless
// `full=1` asks for the whole app (the dock's own "open" link).
const query = new URLSearchParams(location.search);
const page = query.get('page');
const dock = ['/dock', '/dock/'].includes(location.pathname) || (location.pathname === '/' && 'obsstudio' in window && !query.has('full') && (!page || page === 'dashboard'));
ReactDOM.createRoot(root).render(<React.StrictMode><ErrorBoundary>{location.pathname === '/overlay' ? <OverlayPage/> : dock ? <DockView/> : <App/>}</ErrorBoundary></React.StrictMode>);
