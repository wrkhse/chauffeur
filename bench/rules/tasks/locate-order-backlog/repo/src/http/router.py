from handlers.health import health
from handlers.orders import orders

ROUTES = {'/health': health, '/orders': orders}

