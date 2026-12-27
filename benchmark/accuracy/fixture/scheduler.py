"""Job scheduling."""
import asyncio
import functools
from dataclasses import dataclass, field
from enum import Enum

DEFAULT_RETRIES = 3 #@ constant DEFAULT_RETRIES
QUEUE_NAMES: tuple = ("fast", "slow") #@ constant QUEUE_NAMES
_registry = {} #@ variable _registry


def register(kind): #@ function register
    def decorator(cls): #@ function decorator
        _registry[kind] = cls #! use _registry
        return cls
    return decorator #! use decorator


async def drain_queue(name, limit=DEFAULT_RETRIES): #@ function drain_queue
    await asyncio.sleep(0)
    return pick_worker(name) #! call pick_worker


def pick_worker(name): #@ function pick_worker
    def score(worker): #@ function score
        return worker.load
    return max(_registry.values(), key=score) #! use score


@functools.lru_cache(maxsize=None)
def cached_lookup(key): #@ function cached_lookup
    return key


class Priority(Enum): #@ class Priority
    LOW = 1 #@ attribute LOW
    HIGH = 2 #@ attribute HIGH


class SchedulerError(Exception): #@ class SchedulerError
    pass


@dataclass
class Job: #@ class Job
    name: str #@ attribute name
    retries: int = DEFAULT_RETRIES #@ attribute retries
    tags: list = field(default_factory=list) #@ attribute tags

    def run(self): #@ method run
        return self.name


class Worker: #@ class Worker
    timeout = 30 #@ attribute timeout
    max_jobs: int = 4 #@ attribute max_jobs
    registry_key = "worker" #@ attribute registry_key

    class Config: #@ class Config
        strict = True #@ attribute strict

    def __init__(self, load=0): #@ method __init__
        self.load = load
        self.jobs = []

    def run(self): #@ method run
        job = Job("x") #! call Job
        self.submit(job) #! call submit
        return self.is_idle #! use is_idle

    def submit(self, job): #@ method submit
        self.jobs.append(job)
        if len(self.jobs) > self.timeout: #! use timeout
            raise SchedulerError(job) #! use SchedulerError

    async def shutdown(self): #@ method shutdown
        await drain_queue("fast") #! call drain_queue

    @property
    def is_idle(self): #@ property is_idle
        return not self.jobs

    @is_idle.setter
    def is_idle(self, value): #@ property is_idle
        self.jobs = []

    @staticmethod
    def parse_spec(text): #@ method parse_spec
        return text.split(":")

    @classmethod
    def from_spec(cls, text): #@ method from_spec
        cls.parse_spec(text) #! call parse_spec
        return cls()

    @functools.lru_cache(
        maxsize=8,
    )
    def expensive(self): #@ method expensive
        return cached_lookup(self) #! call cached_lookup


if __name__ == "__main__":
    main_worker = Worker.from_spec("a:b")
