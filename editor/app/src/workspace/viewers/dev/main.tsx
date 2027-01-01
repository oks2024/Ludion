// The viewers on one page, for the dev server only: `viewers.html` is no build input.

import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { Parts } from './parts.tsx'
import './page.css'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Parts />
  </StrictMode>,
)
