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
// OBS dock: `/dock`. Docks added before 0.3.0 point at `/?page=dashboard`; inside OBS (which
// injects `window.obsstudio`) they get the dock view too, unless `full=1` asks for the whole app.
const dock = location.pathname === '/dock' || (location.pathname === '/' && 'obsstudio' in window && !new URLSearchParams(location.search).has('full'));
ReactDOM.createRoot(root).render(<React.StrictMode><ErrorBoundary>{location.pathname === '/overlay' ? <OverlayPage/> : dock ? <DockView/> : <App/>}</ErrorBoundary></React.StrictMode>);
