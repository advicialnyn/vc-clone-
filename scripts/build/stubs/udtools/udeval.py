"""What Stanza imports from udtools.udeval; its evaluation is never run in Mimvox."""


class UDError(Exception):
    pass


def build_evaluation_table(*args: object, **kwargs: object) -> str:
    raise NotImplementedError("Mimvox has no udtools: Stanza only reads text here")
