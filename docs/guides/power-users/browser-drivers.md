# Navegadores y drivers BiDi

Esta guía explica qué necesita Blazer para controlar navegadores distintos de
Chrome/Chromium.

## Selección

Blazer mantiene una única interfaz de tools `browser_*`. El modelo no elige el
protocolo.

- Chrome y Chromium usan CDP mediante `chromiumoxide`.
- Firefox, Edge y Safari se detectan como opciones BiDi y requieren su driver.
- La selección y los mensajes de diagnóstico BiDi ya están preparados, pero el
  transporte BiDi todavía no está habilitado en el runtime de apertura de
  sesiones; por ahora una selección BiDi informa de esa limitación y no intenta
  abrir el navegador con CDP.
- Si solo hay un navegador instalado y usable, Blazer puede detectarlo
  automáticamente.
- Si hay varios instalados, el usuario elige desde el selector de navegador,
  aunque uno de ellos todavía necesite instalar su driver.
- Una preferencia explícita del usuario tiene prioridad sobre la detección.

En el runtime local, la preferencia explícita se puede fijar con
`BLAZER_BROWSER=chromium|firefox|edge|safari`. Es configuración del usuario,
no un argumento que el modelo pueda escoger. Si no se fija, Blazer usa el único
navegador usable; si hay varios, devuelve las opciones y pide una elección
explícita.

Chrome/Chromium sigue siendo el camino por defecto porque no necesita un
driver WebDriver adicional.

## Qué es un driver

El backend BiDi se conecta a un pequeño proceso WebDriver que sirve de puente
entre Blazer y el navegador. El nombre depende del navegador y del sistema:

- Firefox: `geckodriver`;
- Edge: `msedgedriver`;
- Safari: `safaridriver`, incluido en macOS.

El driver debe estar disponible en `PATH` o en una ubicación que Blazer pueda
configurar explícitamente.

## Cuando falta el driver

Blazer debe informar de forma accionable:

1. qué navegador se ha detectado;
2. qué driver falta;
3. un enlace a la documentación de Blazer;
4. un enlace a la documentación oficial del driver;
5. el comando o procedimiento recomendado para instalarlo.

La instalación automática puede ofrecerse como acción explícita del usuario
cuando el sistema y el gestor de paquetes sean conocidos. Nunca debe ejecutarse
silenciosamente desde una instrucción del modelo ni descargarse un binario sin
confirmación.

## Diagnóstico rápido

Si Chrome/Chromium funciona pero Firefox o Edge no:

1. comprueba que el navegador está instalado;
2. comprueba que el driver correspondiente existe y es ejecutable;
3. comprueba que el driver está en `PATH`;
4. reinicia la sesión de navegador de Blazer después de instalarlo.

La abstracción BiDi es una decisión de backend. No cambia los nombres, los
argumentos ni el formato de salida de las tools que ve el modelo. La
implementación del transporte BiDi podrá añadirse detrás de esta misma
interfaz sin convertir el protocolo en una decisión del modelo.
